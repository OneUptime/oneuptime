//! What Ask AI writes into code repositories (#18128), asked as the Dashboard asks and on each
//! kind of host OneUptime writes to. A commit or a pull request replaces each file whole, so it
//! is made of files as the model read them, nothing that somebody pushed since is lost, and the
//! values that were hidden from the model stay as the file has them.

use ou_code_host::kind::CodeRepositoryType;
use ou_testkit::CapturedLog;

use super::*;
use crate::ai_run_reads::Rows;
use crate::code_host::{connect, repository, Hosts, HOSTS};

const READ: &str = "read_code_file";
const COMMIT: &str = "commit_code_to_branch";
const PULL_REQUEST: &str = "open_code_pull_request";
const BRANCH: &str = "fix/workers";
const FILE: &str = "config/workers.toml";

/// Ask AI, on a server that reads and writes one project's repositories on code hosts.
struct Server {
    f: Fixture,
    hosts: Hosts,
    /// Each on a kind of host of its own.
    repositories: Vec<(CodeRepositoryType, Uuid)>,
}

/// A server whose project has a repository on each of these hosts.
async fn server(pool: PgPool, on: &[CodeRepositoryType]) -> Result<Server, Failure> {
    // Nothing here reads telemetry, so nothing asks this server for any.
    let telemetry: Arc<dyn ClickHouseQueryClient> = Arc::new(HttpClickHouseQueryClient::new(
        "http://127.0.0.1:9",
        "reader",
        "",
        "none",
    )?);
    let llm = ScriptedProjectLlm::new(Vec::new());
    let f = fixture_of(pool, llm, None, true, Some(telemetry)).await?;
    let hosts = Hosts::install(&f.pool, &f.service).await?;
    let mut repositories = Vec::new();
    for kind in on {
        repositories.push((*kind, connect(&f.pool, f.project, *kind).await?));
    }
    Ok(Server {
        f,
        hosts,
        repositories,
    })
}

impl Server {
    /// Asks in a new conversation, or one that is there, of a model that goes by `script`.
    async fn asks(
        &self,
        conversation: Option<Uuid>,
        mode: &str,
        script: Vec<Reply>,
    ) -> Result<Asked, Failure> {
        *self.f.llm.script.lock() = script.into();
        let mut question = the_question("Have the workers retry five times.");
        question["permissionMode"] = json!(mode);
        if let Some(conversation) = conversation {
            question["conversationId"] = json!(conversation);
        }
        self.f.ask(question).await
    }

    async fn actions(&self, asked: Asked) -> Result<Value, Failure> {
        Ok(self.f.answer_of(asked.assistant_message).await?.1)
    }

    /// The action of this number, from 1, of the answer, once it waits for the person.
    async fn card(&self, asked: Asked, number: usize) -> Result<Value, Failure> {
        for _ in 0..400 {
            // Until the answer proposes one it has no list of them.
            let mut actions = self.actions(asked).await?;
            let action = actions
                .get_mut(number - 1)
                .map(Value::take)
                .unwrap_or_default();
            let run = self
                .f
                .text(
                    r#"SELECT "status" FROM "AIRun" WHERE "_id" = $1"#,
                    asked.run,
                )
                .await?;
            if action["status"] == "Pending" && run.as_deref() == Some("WaitingForApproval") {
                return Ok(action);
            }
            if run.as_deref() == Some("Completed") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let actions = self.actions(asked).await?;
        Err(format!("action {number} does not wait for the person: {actions}").into())
    }

    async fn approves(&self, asked: Asked) -> TestResult {
        let approval = json!({
            "conversationId": asked.conversation.to_string(),
            "assistantMessageId": asked.assistant_message.to_string(),
            "approved": true,
            "language": "en"
        });
        let (status, reply) = self.f.post("respond-to-approval", approval).await?;
        assert_eq!(status, StatusCode::OK, "{reply}");
        Ok(())
    }

    /// The answer's actions once it is finished.
    async fn finished(&self, asked: Asked) -> Result<Value, Failure> {
        let status = self.f.settled_as(asked.run, "Completed").await?;
        assert_eq!(status, "Completed");
        self.actions(asked).await
    }

    /// What the model was told of its call of this id.
    fn told(&self, call: &str) -> String {
        told_for(&self.f.llm, call)
    }
}

/// The model reads the file on `branch`.
fn reads(repository: Uuid, branch: &str) -> Reply {
    let arguments = json!({
        "repositoryId": repository,
        "branchName": branch,
        "filePath": FILE,
    });
    Reply::Call(READ, arguments.to_string().leak())
}

/// What the model asked for with its last read, and the text it was shown, each line without
/// its number.
fn last_read(request: &AiLogRequest) -> (Value, String) {
    let mut calls = request
        .messages
        .iter()
        .flat_map(|message| message.tool_calls.iter().flatten());
    let Some(read) = calls.rfind(|call| call.name == READ) else {
        return (Value::Null, String::new());
    };
    let shown = request
        .messages
        .iter()
        .find(|message| message.tool_call_id.as_deref() == Some(read.id.as_str()))
        .map(|message| message.content.as_str())
        .unwrap_or_default();
    let lines = shown
        .lines()
        .filter_map(|line| line.trim_start().split_once("| "))
        .filter(|(number, _)| number.parse::<usize>().is_ok())
        .map(|(_, line)| format!("{line}\n"))
        .collect();
    (Value::Object(read.arguments.clone()), lines)
}

/// The model writes the file it read last whole, with five retries, to the branch it read.
fn commits_five_retries(request: &AiLogRequest) -> Value {
    let (asked, shown) = last_read(request);
    json!({
        "repositoryId": asked["repositoryId"],
        "branchName": asked["branchName"],
        "commitMessage": "Retry five times",
        "changes": [{
            "filePath": FILE,
            "content": shown.replace("retries = 3", "retries = 5"),
        }],
    })
}

/// The same, in a pull request.
fn proposes_five_retries(request: &AiLogRequest) -> Value {
    let commit = commits_five_retries(request);
    json!({
        "repositoryId": commit["repositoryId"],
        "title": "Retry five times",
        "description": "Three tries were not enough on Tuesday.",
        "changes": commit["changes"],
    })
}

/// A call of either action that writes the file without looking at it.
fn unseen(repository: Uuid, branch: &str) -> Value {
    json!({
        "repositoryId": repository,
        "branchName": branch,
        "commitMessage": "Retry five times",
        "title": "Retry five times",
        "description": "Three tries were not enough on Tuesday.",
        "changes": [{ "filePath": FILE, "content": "retries = 5\n" }],
    })
}

/// The model makes this call.
fn calls(tool: &'static str, arguments: &Value) -> Reply {
    Reply::Call(tool, arguments.to_string().leak())
}

fn writes_unseen(repository: Uuid, tool: &'static str) -> Reply {
    calls(tool, &unseen(repository, BRANCH))
}

const DONE: Reply = Reply::Answer("It is written.");

/// Whether the action failed, and what the model was told of it.
fn refused(server: &Server, action: &Value) -> Result<String, Failure> {
    assert_eq!(action["status"], "Failed", "{action}");
    Ok(server.told(action["id"].as_str().ok_or("no id")?))
}

/// The tables that hold one of `texts` in any column of any row.
async fn tables_that_hold(pool: &PgPool, texts: &[&str]) -> Result<Vec<String>, Failure> {
    let tables: Vec<String> = sqlx::query_scalar(
        r#"SELECT table_name::text FROM information_schema.tables
           WHERE table_schema = current_schema() AND table_type = 'BASE TABLE'"#,
    )
    .fetch_all(pool)
    .await?;
    let patterns: Vec<String> = texts.iter().map(|text| format!("%{text}%")).collect();
    let mut found = Vec::new();
    for table in tables {
        let holds: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT EXISTS (SELECT 1 FROM "{table}" AS kept WHERE kept::text LIKE ANY ($1))"#
        )))
        .bind(&patterns)
        .fetch_one(pool)
        .await?;
        if holds {
            found.push(table);
        }
    }
    Ok(found)
}

/// What the file holds that is hidden from the model.
const HIDDEN: [&str; 4] = [
    "ana@example.com",
    "203.0.113.7",
    "made-up-for-this-test",
    "198.51.100.4",
];

/// The file, with those values in it: two of its lines read the same.
const WITH_VALUES: &str = "retries = 3\n\
    owner = \"ana@example.com\"\n\
    primary = \"203.0.113.7\"\n\
    api_key = \"made-up-for-this-test\"\n\
    [[peer]]\n\
    address = \"198.51.100.4\"\n\
    [[peer]]\n\
    address = \"198.51.100.4\"\n";

fn with_five_retries(text: &str) -> Option<String> {
    Some(text.replace("retries = 3", "retries = 5"))
}

#[tokio::test]
async fn a_commit_writes_each_hidden_value_as_the_file_has_it_and_keeps_none() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let log = CapturedLog::default();
    let _listening = log.listen();
    let s = server(pool, &HOSTS).await?;
    for (kind, repository) in &s.repositories {
        let host = s.hosts.on(*kind);
        host.branch(BRANCH);
        host.push(BRANCH, FILE, WITH_VALUES);
        let script = vec![
            reads(*repository, BRANCH),
            Reply::Made(COMMIT, commits_five_retries),
            DONE,
        ];
        let asked = s.asks(None, "AskForApproval", script).await?;
        let card = s.card(asked, 1).await?;
        assert_eq!(card["title"], "Commit 1 file to fix/workers", "{kind:?}");
        // It was read as it is, and whole: there is nothing to say of it.
        assert!(card["description"].is_null(), "{kind:?}: {card}");
        s.approves(asked).await?;
        let actions = s.finished(asked).await?;
        assert_eq!(actions[0]["status"], "Executed", "{kind:?}: {actions}");
        let written = host.text(BRANCH, FILE);
        assert_eq!(written, with_five_retries(WITH_VALUES), "{kind:?}");
        let message = host.last_message(BRANCH);
        assert_eq!(message.as_deref(), Some("Retry five times"));
        let head = host.head(BRANCH).ok_or("no head")?;
        let told = s.told("call-commit_code_to_branch");
        assert!(told.contains(&format!("commitSha: {head}")), "{told}");
    }
    // The model was shown placeholders, and nothing that is kept or logged holds a value.
    let calls = s.f.llm.calls_of(OBSERVABILITY_CHAT_FEATURE);
    let shown = calls
        .iter()
        .flat_map(|call| call.messages.iter().map(|message| message.content.clone()));
    let texts: Vec<String> = shown.chain(log.lines()).collect();
    assert!(texts.iter().any(|text| text.contains("[redacted-ip]")));
    for value in HIDDEN {
        let holding = texts.iter().find(|text| text.contains(value));
        assert_eq!(holding, None, "{value}");
    }
    let kept = tables_that_hold(&s.f.pool, &HIDDEN).await?;
    assert_eq!(kept, Vec::<String>::new());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn values_on_lines_that_read_the_same_are_said_before_a_placeholder_is_written() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = server(pool, &[CodeRepositoryType::GitLab]).await?;
    let (kind, repository) = s.repositories[0];
    let host = s.hosts.on(kind);
    let text = "retries = 3\n\
        primary = \"203.0.113.7\"\n\
        [[peer]]\n\
        address = \"198.51.100.4\"\n\
        [[peer]]\n\
        address = \"198.51.100.5\"\n";
    host.branch(BRANCH);
    host.push(BRANCH, FILE, text);
    let script = || {
        vec![
            reads(repository, BRANCH),
            Reply::Made(COMMIT, commits_five_retries),
            DONE,
        ]
    };
    // Nobody is asked: it is not made.
    let asked = s.asks(None, "AutoRun", script()).await?;
    let skipped = s.finished(asked).await?;
    assert_eq!(skipped[0]["status"], "Skipped", "{skipped}");
    let why = "Not committed: Ask AI's version of a file writes placeholders in place of values hidden from it.";
    assert_eq!(skipped[0]["resultSummary"], why);
    let told = s.told("call-commit_code_to_branch");
    assert!(
        told.contains("your version writes [redacted-ip] on lines 4 and 6"),
        "{told}"
    );
    assert_eq!(host.text(BRANCH, FILE).as_deref(), Some(text));

    // Asked: the card says so, and the other value is written back when it is approved.
    let asked = s.asks(None, "AskForApproval", script()).await?;
    let card = s.card(asked, 1).await?;
    assert_eq!(
        card["description"],
        "Values that look like secrets or personal data were hidden from Ask AI, and its version of this file writes placeholders in their place: config/workers.toml."
    );
    s.approves(asked).await?;
    let actions = s.finished(asked).await?;
    assert_eq!(actions[0]["status"], "Executed", "{actions}");
    let expected = "retries = 5\n\
        primary = \"203.0.113.7\"\n\
        [[peer]]\n\
        address = \"[redacted-ip]\"\n\
        [[peer]]\n\
        address = \"[redacted-ip]\"\n";
    assert_eq!(host.text(BRANCH, FILE).as_deref(), Some(expected));
    Ok(())
}

const WAITS_10: &str = "retries = 3\nwait_seconds = 10\n";
const WAITS_20: &str = "retries = 3\nwait_seconds = 20\n";
const WAITS_30: &str = "retries = 3\nwait_seconds = 30\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_is_pushed_before_a_commit_is_made_is_never_written_over() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = server(pool, &HOSTS).await?;
    let moved = "Nothing was committed: config/workers.toml changed on fix/workers after this commit was shown for approval, or could not be read there again, so committing it now could undo a change nobody saw. Read each of them again with read_code_file and branchName \"fix/workers\", and propose the commit again on the files as they are now.";
    for (kind, repository) in &s.repositories {
        let host = s.hosts.on(*kind);
        host.branch(BRANCH);
        host.push(BRANCH, FILE, WAITS_10);
        let reads_and_commits = || {
            [
                reads(*repository, BRANCH),
                Reply::Made(COMMIT, commits_five_retries),
            ]
        };
        let mut script: Vec<Reply> = [(); 3].iter().flat_map(|()| reads_and_commits()).collect();
        script.push(DONE);
        let asked = s.asks(None, "AskForApproval", script).await?;

        // Somebody pushes while the card waits for the person.
        s.card(asked, 1).await?;
        host.push(BRANCH, FILE, WAITS_20);
        s.approves(asked).await?;
        s.card(asked, 2).await?;
        assert_eq!(host.text(BRANCH, FILE).as_deref(), Some(WAITS_20));

        // Somebody pushes while the approved commit is being made: its host refuses it.
        host.push_before_next_commit(BRANCH, FILE, WAITS_30);
        s.approves(asked).await?;
        s.card(asked, 3).await?;
        assert_eq!(host.text(BRANCH, FILE).as_deref(), Some(WAITS_30));

        // Read again as it is now, it is committed with both changes in it.
        s.approves(asked).await?;
        let actions = s.finished(asked).await?;
        assert_eq!(actions[2]["status"], "Executed", "{kind:?}: {actions}");
        let written = host.text(BRANCH, FILE);
        assert_eq!(written, with_five_retries(WAITS_30), "{kind:?}");
        for action in [&actions[0], &actions[1]] {
            let told = refused(&s, action)?;
            assert!(told.contains(moved), "{kind:?}: {told}");
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pull_request_that_would_undo_a_push_is_not_opened() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = server(pool, &HOSTS).await?;
    for (kind, repository) in &s.repositories {
        let host = s.hosts.on(*kind);
        host.push("main", FILE, WAITS_10);
        let script = vec![
            reads(*repository, "main"),
            Reply::Made(PULL_REQUEST, proposes_five_retries),
            reads(*repository, "main"),
            Reply::Made(PULL_REQUEST, proposes_five_retries),
            DONE,
        ];
        let asked = s.asks(None, "AskForApproval", script).await?;
        s.card(asked, 1).await?;
        // The files are read once more when it is approved, and somebody pushes right after.
        host.push_after_next_read("main", FILE, WAITS_20);
        s.approves(asked).await?;
        s.card(asked, 2).await?;
        assert!(host.pull_requests().is_empty(), "{kind:?}");

        s.approves(asked).await?;
        let actions = s.finished(asked).await?;
        let told = refused(&s, &actions[0])?;
        assert!(
            told.contains("No pull request was opened: config/workers.toml changed on main after this pull request was shown for approval"),
            "{kind:?}: {told}"
        );
        assert_eq!(actions[1]["status"], "Executed", "{kind:?}: {actions}");
        let opened = host.pull_requests();
        let head = &opened.first().ok_or("none was opened")?.head;
        assert_eq!(host.text(head, FILE), with_five_retries(WAITS_20));
        assert_eq!(host.text("main", FILE).as_deref(), Some(WAITS_20));
    }
    Ok(())
}

/// The card's lines of the only action, once it waits for the person.
async fn said_on_card(s: &Server, asked: Asked) -> Result<String, Failure> {
    let card = s.card(asked, 1).await?;
    Ok(card["description"].as_str().unwrap_or_default().to_string())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_card_says_what_the_change_writes_over_unseen() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = server(pool, &HOSTS).await?;
    let ask = |script: Vec<Reply>| s.asks(None, "AskForApproval", script);
    let commits = || Reply::Made(COMMIT, commits_five_retries);
    let proposes = || Reply::Made(PULL_REQUEST, proposes_five_retries);
    for (kind, repository) in &s.repositories {
        let (host, repository) = (s.hosts.on(*kind), *repository);
        host.push("main", FILE, WAITS_10);
        let deployed = host.head("main").ok_or("no head")?;
        host.branch(BRANCH);

        // Pushed after it was read.
        host.push_after_next_read(BRANCH, FILE, WAITS_20);
        let asked = ask(vec![reads(repository, BRANCH), commits()]).await?;
        assert_eq!(
            said_on_card(&s, asked).await?,
            "This file changed on fix/workers after Ask AI read it, and Ask AI's version undoes that change: config/workers.toml.",
            "{kind:?}"
        );
        // Read on the main branch, which has another version of it.
        let asked = ask(vec![
            reads(repository, "main"),
            writes_unseen(repository, COMMIT),
        ])
        .await?;
        assert_eq!(
            said_on_card(&s, asked).await?,
            "Ask AI read this file on main, but it is different on fix/workers, so Ask AI's version may undo changes made there: config/workers.toml.",
            "{kind:?}"
        );
        // Never read.
        let asked = ask(vec![writes_unseen(repository, COMMIT)]).await?;
        assert_eq!(
            said_on_card(&s, asked).await?,
            "Ask AI wrote this file without reading it, and it replaces the one on fix/workers: config/workers.toml.",
            "{kind:?}"
        );
        // Read only in part.
        let part = json!({
            "repositoryId": repository, "branchName": BRANCH, "filePath": FILE, "endLine": 1
        });
        let asked = ask(vec![Reply::Call(READ, part.to_string().leak()), commits()]).await?;
        assert_eq!(
            said_on_card(&s, asked).await?,
            "Ask AI read only part of this file, and its version replaces all of it: config/workers.toml.",
            "{kind:?}"
        );
        // Read at the commit an exception came from, which the main branch has moved on from.
        host.push("main", FILE, WAITS_30);
        let at_commit = json!({
            "repositoryId": repository, "filePath": FILE, "commitSha": deployed
        });
        let at_commit: &'static str = at_commit.to_string().leak();
        let asked = ask(vec![Reply::Call(READ, at_commit), proposes()]).await?;
        assert_eq!(
            said_on_card(&s, asked).await?,
            "This file changed on main after Ask AI read it, and Ask AI's version undoes that change: config/workers.toml.",
            "{kind:?}"
        );
        // As the main branch has it still, it was read as it is.
        host.push("main", FILE, WAITS_10);
        let asked = ask(vec![Reply::Call(READ, at_commit), proposes()]).await?;
        assert_eq!(said_on_card(&s, asked).await?, "", "{kind:?}");
        // The host does not answer.
        host.fail_reads_of(FILE);
        let asked = ask(vec![writes_unseen(repository, COMMIT)]).await?;
        assert_eq!(
            said_on_card(&s, asked).await?,
            "OneUptime could not check this file on fix/workers against what Ask AI read: config/workers.toml.",
            "{kind:?}"
        );
    }
    Ok(())
}

/// The reason a skipped action's row gives, as the Dashboard says it in the reader's language.
fn reason(action: &Value) -> &Value {
    assert_eq!(action["status"], "Skipped", "{action}");
    assert_eq!(action["requiresApproval"], false, "{action}");
    let reason = &action["words"]["reason"]["template"];
    assert_eq!(action["resultSummary"], *reason, "{action}");
    reason
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn in_auto_run_a_change_over_what_was_not_seen_is_not_made_and_its_row_says_why() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = server(pool, &HOSTS).await?;
    for (kind, repository) in &s.repositories {
        let (host, repository) = (s.hosts.on(*kind), *repository);
        host.push("main", FILE, WAITS_10);
        host.branch(BRANCH);
        let new_file = json!({
            "repositoryId": repository,
            "branchName": BRANCH,
            "commitMessage": "Say how often",
            "changes": [{ "filePath": "docs/retries.md", "content": "Five times.\n" }],
        });
        let script = vec![
            writes_unseen(repository, COMMIT),
            writes_unseen(repository, PULL_REQUEST),
            // A file that is not there is nothing to read first.
            calls(COMMIT, &new_file),
            reads(repository, BRANCH),
            Reply::Made(COMMIT, commits_five_retries),
            DONE,
        ];
        let asked = s.asks(None, "AutoRun", script).await?;
        let actions = s.finished(asked).await?;
        assert_eq!(
            reason(&actions[0]),
            "Not committed: Ask AI had not read a file the commit replaces."
        );
        assert_eq!(
            reason(&actions[1]),
            "Not opened: Ask AI had not read a file the pull request replaces."
        );
        assert!(host.pull_requests().is_empty(), "{kind:?}");
        let told = s.told("call-commit_code_to_branch");
        assert!(
            told.contains("Not done: nothing was committed to fix/workers, because writing these files whole would undo or replace what you have not read there:\n- config/workers.toml is on fix/workers, and you have not read it."),
            "{kind:?}: {told}"
        );
        for made in [&actions[2], &actions[3]] {
            assert_eq!(made["status"], "Executed", "{kind:?}: {actions}");
        }
        let written = host.text(BRANCH, FILE);
        assert_eq!(written, with_five_retries(WAITS_10), "{kind:?}");
        let new = host.text(BRANCH, "docs/retries.md");
        assert_eq!(new.as_deref(), Some("Five times.\n"), "{kind:?}");

        // In the next answer of the conversation the model has the text no more.
        let script = vec![calls(COMMIT, &new_file), DONE];
        let asked = s.asks(Some(asked.conversation), "AutoRun", script).await?;
        let actions = s.finished(asked).await?;
        assert_eq!(
            reason(&actions[0]),
            "Not committed: Ask AI had read a file the commit replaces only in an earlier answer, and no longer had its text."
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_a_long_answer_left_out_is_one_whose_text_it_has_no_more() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = server(pool, &[CodeRepositoryType::GitHub]).await?;
    let (kind, repository) = s.repositories[0];
    let host = s.hosts.on(kind);
    host.push("main", FILE, WAITS_10);
    host.branch(BRANCH);
    // So many long results that an answer leaves out its oldest one, which showed the file.
    *s.f.tools.rows.lock() = Some("checkout is slow. ".repeat(2_000));
    let reads_long = || {
        let pages = (0..9).map(|at| calls(TOOL, &json!({ "skip": at })));
        [reads(repository, BRANCH)].into_iter().chain(pages)
    };
    let new_file = json!({
        "repositoryId": repository,
        "branchName": BRANCH,
        "commitMessage": "Say how often",
        "changes": [{ "filePath": "docs/retries.md", "content": "Five times.\n" }],
    });
    let left_out = "Ask AI read this file earlier in this answer and no longer has its text, and its version replaces all of it: config/workers.toml.";

    // While the run waits for a person, and after, it knows what it left out.
    let then = [
        calls(COMMIT, &new_file),
        writes_unseen(repository, COMMIT),
        DONE,
    ];
    let script = reads_long().chain(then).collect();
    let asked = s.asks(None, "AskForApproval", script).await?;
    assert_eq!(said_on_card(&s, asked).await?, "");
    s.approves(asked).await?;
    let card = s.card(asked, 2).await?;
    assert_eq!(card["description"], left_out);

    // In Auto-run it reads the file again before its change is made.
    let then = [
        writes_unseen(repository, COMMIT),
        reads(repository, BRANCH),
        Reply::Made(COMMIT, commits_five_retries),
        DONE,
    ];
    let script = reads_long().chain(then).collect();
    let asked = s.asks(None, "AutoRun", script).await?;
    let actions = s.finished(asked).await?;
    assert_eq!(
        reason(&actions[0]),
        "Not committed: Ask AI had read a file the commit replaces earlier in this answer, and no longer had its text."
    );
    assert_eq!(actions[1]["status"], "Executed", "{actions}");
    assert_eq!(host.text(BRANCH, FILE), with_five_retries(WAITS_10));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pull_request_says_who_wrote_it_what_to_look_at_and_asks_the_owners() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = server(pool, &HOSTS).await?;
    let by = "_Proposed by OneUptime AI from a chat conversation. Review carefully before merging: this change was written by an agent that reads production telemetry._";
    for (kind, repository) in &s.repositories {
        let (host, repository) = (s.hosts.on(*kind), *repository);
        host.push("main", FILE, WAITS_10);
        host.push("main", "CODEOWNERS", "config/ @ana @acme/platform\n");
        let script = vec![
            reads(repository, "main"),
            Reply::Made(PULL_REQUEST, proposes_five_retries),
            DONE,
        ];
        let asked = s.asks(None, "AskForApproval", script).await?;
        let card = s.card(asked, 1).await?;
        assert_eq!(card["title"], "Open pull request: Retry five times");
        assert!(card["description"].is_null(), "{kind:?}: {card}");
        s.approves(asked).await?;
        let actions = s.finished(asked).await?;
        assert_eq!(actions[0]["status"], "Executed", "{kind:?}: {actions}");

        let opened = host.pull_requests();
        let first = opened.first().ok_or("none was opened")?;
        assert_eq!(first.title, "Retry five times");
        assert_eq!(first.base, "main");
        let made_up = first.head.strip_prefix("oneuptime-ai/retry-five-times-");
        assert_eq!(made_up.map(str::len), Some(8), "{}", first.head);
        assert_eq!(
            first.body,
            format!("Three tries were not enough on Tuesday.\n\n---\n{by}")
        );
        // GitLab asks people alone.
        let owners: &[&str] = match kind {
            CodeRepositoryType::GitLab => &["ana"],
            _ => &["ana", "platform"],
        };
        assert_eq!(first.reviewers, owners, "{kind:?}");
        assert_eq!(host.text(&first.head, FILE), with_five_retries(WAITS_10));
        assert_eq!(host.text("main", FILE).as_deref(), Some(WAITS_10));

        let (label, what) = match kind {
            CodeRepositoryType::GitLab => ("!1", "merge request"),
            _ => ("#1", "pull request"),
        };
        let told = s.told("call-open_code_pull_request");
        let asked_of = match owners {
            [_] => "requestedReviewers: @ana\n",
            _ => "requestedReviewers: @ana, @acme/platform\n",
        };
        for said in [
            &format!("Opened {what} {label} on acme/shop, ready for review.\n"),
            &format!("branch: {} → main\n", first.head),
            asked_of,
            "It is NOT merged.",
        ] {
            assert!(told.contains(said), "{kind:?}: {told}");
        }
        assert_recorded(&s, repository, &first.head).await?;

        // One approved although its files were not read says so to whoever reviews it.
        let script = vec![writes_unseen(repository, PULL_REQUEST), DONE];
        let asked = s.asks(None, "AskForApproval", script).await?;
        s.card(asked, 1).await?;
        s.approves(asked).await?;
        s.finished(asked).await?;
        let opened = host.pull_requests();
        assert_eq!(
            opened.get(1).map(|second| second.body.as_str()),
            Some(format!("Three tries were not enough on Tuesday.\n\n---\n{by}\n\n**Check these files' diffs.** Before this was approved, OneUptime said AI's versions of them may undo or replace what it did not read:\n- `config/workers.toml`: AI did not read it before writing it.").as_str()),
            "{kind:?}"
        );
    }
    Ok(())
}

/// Checks OneUptime's own record of the first pull request, which the repository's cap counts.
async fn assert_recorded(s: &Server, repository: Uuid, head: &str) -> TestResult {
    let kept: Value = sqlx::query_scalar(
        r#"SELECT to_jsonb(kept) FROM "AIAgentTaskPullRequest" AS kept
           WHERE "codeRepositoryId" = $1"#,
    )
    .bind(repository)
    .fetch_one(&s.f.pool)
    .await?;
    for (column, value) in [
        ("projectId", json!(s.f.project)),
        ("title", json!("Retry five times")),
        (
            "description",
            json!("Three tries were not enough on Tuesday."),
        ),
        ("pullRequestNumber", json!(1)),
        ("pullRequestId", json!(7001)),
        ("pullRequestState", json!("open")),
        ("headRefName", json!(head)),
        ("baseRefName", json!("main")),
        ("repoOrganizationName", json!("acme")),
        ("repoName", json!("shop")),
        ("createdByUserId", json!(s.f.asker)),
        ("carriedIncidentIds", Value::Null),
    ] {
        assert_eq!(kept[column], value, "{column}: {kept}");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_projects_policies_are_asked_before_the_card_and_again_before_the_change() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = server(pool.clone(), &[CodeRepositoryType::GitHub]).await?;
    let (kind, repository) = s.repositories[0];
    let host = s.hosts.on(kind);
    host.push("main", FILE, WAITS_10);
    host.branch(BRANCH);
    let rows = Rows { pool: &pool };
    rows.incident(s.f.project, false, None).await?;
    let frozen = "Action blocked during active critical incident freeze (Checkout is down).";
    let resolve = |is_resolved: bool| {
        let pool = pool.clone();
        async move {
            sqlx::query(r#"UPDATE "IncidentState" SET "isResolvedState" = $1"#)
                .bind(is_resolved)
                .execute(&pool)
                .await
        }
    };
    let nothing_was_written = || {
        assert_eq!(host.text(BRANCH, FILE).as_deref(), Some(WAITS_10));
        assert!(host.pull_requests().is_empty());
        assert_eq!(host.branches(), [BRANCH, "main"]);
    };
    for (tool, made, call) in [
        (
            COMMIT,
            commits_five_retries as fn(&AiLogRequest) -> Value,
            "call-commit_code_to_branch",
        ),
        (
            PULL_REQUEST,
            proposes_five_retries,
            "call-open_code_pull_request",
        ),
    ] {
        let script = || vec![reads(repository, BRANCH), Reply::Made(tool, made), DONE];
        // No card is shown for what they refuse, and nobody asks them in vain.
        let asked = s.asks(None, "AskForApproval", script()).await?;
        let actions = s.finished(asked).await?;
        assert!(actions[0].is_null(), "{tool}: {actions}");
        let told = s.told(call);
        assert!(told.contains(&format!("Not done: {frozen}")), "{told}");
        // In Auto-run the row says it.
        let asked = s.asks(None, "AutoRun", script()).await?;
        let actions = s.finished(asked).await?;
        assert_eq!(actions[0]["status"], "Skipped", "{tool}: {actions}");
        assert_eq!(actions[0]["resultSummary"], frozen);
        nothing_was_written();

        // What they refuse only once the card is approved is not made either.
        resolve(true).await?;
        let asked = s.asks(None, "AskForApproval", script()).await?;
        s.card(asked, 1).await?;
        resolve(false).await?;
        s.approves(asked).await?;
        let actions = s.finished(asked).await?;
        let told = refused(&s, &actions[0])?;
        assert!(told.contains(frozen), "{told}");
        nothing_was_written();
    }
    // A CI workflow takes two people's approval, and a chat has one person's.
    resolve(true).await?;
    let workflow = json!({
        "repositoryId": repository,
        "branchName": BRANCH,
        "commitMessage": "Test less",
        "changes": [{ "filePath": ".github/workflows/ci.yml", "content": "on: push\n" }],
    });
    let script = vec![calls(COMMIT, &workflow), DONE];
    let asked = s.asks(None, "AskForApproval", script).await?;
    assert!(s.finished(asked).await?[0].is_null());
    let told = s.told("call-commit_code_to_branch");
    assert!(
        told.contains("Changes touching sensitive paths (.github/workflows/ci.yml) require elevated policy approval."),
        "{told}"
    );
    nothing_was_written();
    Ok(())
}

/// Asks for these calls where a person is asked about each: no card is shown for any, and this
/// is what the model was told of them.
async fn told_instead_of_cards(
    s: &Server,
    asked_for: &[(&'static str, Value)],
) -> Result<Vec<String>, Failure> {
    let script = asked_for.iter().map(|(tool, call)| calls(tool, call));
    let asked = s
        .asks(None, "AskForApproval", script.chain([DONE]).collect())
        .await?;
    let actions = s.finished(asked).await?;
    assert!(actions[0].is_null(), "{actions}");
    let mut told: Vec<String> = Vec::new();
    for (index, (tool, _)) in asked_for.iter().enumerate() {
        let earlier = asked_for[..index]
            .iter()
            .filter(|(before, _)| before == tool);
        told.push(match earlier.count() {
            0 => s.told(&format!("call-{tool}")),
            earlier => s.told(&format!("call-{tool}-{}", earlier + 1)),
        });
    }
    Ok(told)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_commits_to_no_default_protected_or_missing_branch() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = server(pool, &HOSTS).await?;
    for (kind, repository) in &s.repositories {
        let (host, repository) = (s.hosts.on(*kind), *repository);
        host.push("main", FILE, WAITS_10);
        host.branch("release/1");
        host.protect("release/1");
        let refusals = [
            (
                "main",
                "\"main\" is the default branch of acme/shop, and chat may never commit to it.",
            ),
            (
                "refs/heads/Main",
                "\"Main\" is the default branch of acme/shop, and chat may never commit to it.",
            ),
            (
                "release/1",
                "Branch \"release/1\" is protected in acme/shop, so chat may not commit to it.",
            ),
            ("nowhere", "Branch \"nowhere\" does not exist in acme/shop."),
            ("", "branchName is required."),
        ];
        let commits = refusals.map(|(branch, _)| (COMMIT, unseen(repository, branch)));
        let told = told_instead_of_cards(&s, &commits).await?;
        for (told, (_, why)) in told.iter().zip(refusals) {
            assert!(
                told.contains(&format!("Not done: {why}")),
                "{kind:?}: {told}"
            );
        }
        assert_eq!(host.branches(), ["main", "release/1"]);
        assert_eq!(host.text("main", FILE).as_deref(), Some(WAITS_10));

        // A pull request comes from a new branch, never from one that is there.
        host.take_next_branch_name();
        let script = vec![
            reads(repository, "main"),
            Reply::Made(PULL_REQUEST, proposes_five_retries),
            DONE,
        ];
        let asked = s.asks(None, "AskForApproval", script).await?;
        s.card(asked, 1).await?;
        s.approves(asked).await?;
        let told = refused(&s, &s.finished(asked).await?[0])?;
        assert!(
            told.contains(
                "already exists in acme/shop. Try again: a fresh branch name will be generated."
            ),
            "{kind:?}: {told}"
        );
        assert!(host.pull_requests().is_empty(), "{kind:?}");

        // Which branch is the default one is the host's to say.
        host.forget_default_branch();
        let either = [COMMIT, PULL_REQUEST].map(|tool| (tool, unseen(repository, "release/1")));
        for told in told_instead_of_cards(&s, &either).await? {
            let why = "Not done: Could not determine the default branch of acme/shop.";
            assert!(told.contains(why), "{kind:?}: {told}");
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_writes_to_no_repository_it_or_the_person_may_not_change() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = server(pool.clone(), &[CodeRepositoryType::GitHub]).await?;
    let (kind, connected) = s.repositories[0];
    s.hosts.on(kind).push("main", FILE, WAITS_10);
    let project = s.f.project;
    let other_installation = Some("1111");
    let (github, gitlab) = (CodeRepositoryType::GitHub, CodeRepositoryType::GitLab);
    let refusals = [
        (
            repository(&pool, project, github, None, other_installation).await?,
            "Not done: No readable repository with id",
        ),
        (
            repository(&pool, project, gitlab, None, None).await?,
            "Not done: No readable repository with id",
        ),
        (
            repository(&pool, project, CodeRepositoryType::Git, None, None).await?,
            "Not done: OneUptime cannot read the code of this repository.",
        ),
        (Uuid::new_v4(), "Not done: No readable repository with id"),
    ];
    for (repository, why) in refusals {
        let either = [COMMIT, PULL_REQUEST].map(|tool| (tool, unseen(repository, BRANCH)));
        for told in told_instead_of_cards(&s, &either).await? {
            assert!(told.contains(why), "{told}");
        }
    }

    // Somebody who reads every repository, and changes those with a label this one has not.
    let changes_labelled = UserPermission {
        label_ids: vec![Uuid::new_v4().to_string()],
        ..UserPermission::allow("EditCodeRepository")
    };
    s.f.resolver.set_user_tenant_permissions(
        s.f.asker.to_string(),
        project.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("Viewer"), changes_labelled],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let either = [COMMIT, PULL_REQUEST].map(|tool| (tool, unseen(connected, BRANCH)));
    for told in told_instead_of_cards(&s, &either).await? {
        assert!(
            told.contains("Not done: You do not have permission to change the repository acme/shop in OneUptime, so chat cannot write code to it for you. Do not retry it."),
            "{told}"
        );
    }
    assert!(s.hosts.on(kind).pull_requests().is_empty());
    assert_eq!(s.hosts.on(kind).branches(), ["main"]);
    Ok(())
}
