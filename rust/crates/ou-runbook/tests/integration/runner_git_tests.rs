//! The git a Runner runs itself in a repository it cloned (`runner_git`), with a real git:
//! what it is handed, whose settings it goes by, and when it ends. Node's
//! `Tests/Utils/GitReadCommand.test.ts` asked the same of every git that reads; here it holds
//! for the ones that commit and push too.
//!
//! What depends on the Runner's own environment runs in a child process that has it
//! (`runner_environment_tests`).

use futures::StreamExt as _;
use ou_runbook::git_host_guard::GitHostGuard;
use ou_runbook::{
    add_paths, checkout_new_branch, clone_repository, commit_changes, git_changed_files,
    last_commit_changes, push_branch, ClonedRepository, CodeFixRepositorySpec,
    CodeFixRepositoryToken, ReproductionStateMachine, RunnerSandboxConfig, RunnerSandboxDriver,
    SecretRedactor, WorkingCopy, WorkspaceToolRuntime,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;

type TestResult = Result<(), Box<dyn Error>>;

/// Set in a child process: where it finds what its parent made. It does its part of the test
/// instead of starting a child.
const CHILD: &str = "OU_RUNBOOK_TEST_RUNNER_GIT";

const TOKEN: &str = "ghs-token-of-the-repository";

/// The folder of a stand-in for git, first in a child's PATH.
const STAND_IN: &str = "stand-in";

fn ensure(holds: bool, says: impl FnOnce() -> String) -> TestResult {
    if holds {
        Ok(())
    } else {
        Err(says().into())
    }
}

/// The git on this machine.
fn real_git() -> Result<PathBuf, Box<dyn Error>> {
    let path = std::env::var_os("PATH").ok_or("PATH is set")?;
    std::env::split_paths(&path)
        .filter(|folder| !folder.ends_with(STAND_IN))
        .map(|folder| folder.join("git"))
        .find(|git| git.is_file())
        .ok_or_else(|| "git is installed".into())
}

/// Git as the repository's own commands run it: it goes by the settings in the repository.
/// None of this machine's.
fn plain_git(cwd: &Path, args: &[&str]) -> Result<std::process::Output, Box<dyn Error>> {
    let out = Command::new(real_git()?)
        .args([
            "-c",
            "user.name=Somebody",
            "-c",
            "user.email=somebody@example.com",
            "-c",
            "protocol.file.allow=always",
        ])
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", "/nonexistent")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .output()?;
    Ok(out)
}

fn git(cwd: &Path, args: &[&str]) -> Result<String, Box<dyn Error>> {
    let out = plain_git(cwd, args)?;
    if !out.status.success() {
        return Err(format!("git {args:?}: {}", String::from_utf8_lossy(&out.stderr)).into());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn write_program(path: &Path, script: &str) -> TestResult {
    fs::write(path, format!("#!/bin/sh\n{script}"))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

/// A repository at `folder` with these files in its one commit, `first`.
fn repository(folder: &Path, files: &[(&str, &str)]) -> TestResult {
    fs::create_dir_all(folder)?;
    git(folder, &["init", "-q", "-b", "main"])?;
    for (path, content) in files {
        fs::write(folder.join(path), content)?;
    }
    git(folder, &["add", "-A"])?;
    git(folder, &["commit", "-q", "-m", "first"])?;
    Ok(())
}

/// The files of the repository the tests work in. Those that end with `.dat` name a filter
/// and a way to show their changes, which nobody has set up.
const FILES: [(&str, &str); 4] = [
    (".gitattributes", "*.dat filter=named diff=named\n"),
    ("a.txt", "one\ntwo\n"),
    ("b.dat", "x\n"),
    ("caf\u{e9}.txt", "au lait\n"),
];

/// A bare repository at `root/shop.git`, with these files in its one commit, `first`, and
/// another repository, `library`, as its submodule, which says to look at its files too.
fn origin(root: &Path, files: &[(&str, &str)]) -> Result<PathBuf, Box<dyn Error>> {
    let (seed, bare) = (root.join("seed"), root.join("shop.git"));
    let library = root.join("library");
    repository(
        &library,
        &[(".gitattributes", "*.dat filter=named\n"), ("l.dat", "l\n")],
    )?;
    repository(&seed, files)?;
    let from = library.display().to_string();
    git(&seed, &["submodule", "add", "-q", &from, "library"])?;
    git(
        &seed,
        &[
            "config",
            "--file",
            ".gitmodules",
            "submodule.library.ignore",
            "none",
        ],
    )?;
    git(&seed, &["add", "-A"])?;
    git(&seed, &["commit", "-q", "--amend", "-m", "first"])?;
    let (from, to) = (seed.display().to_string(), bare.display().to_string());
    git(root, &["clone", "-q", "--bare", &from, &to])?;
    Ok(bare)
}

fn specification() -> CodeFixRepositorySpec {
    CodeFixRepositorySpec {
        id: "repo-1".to_string(),
        organization_name: "acme".to_string(),
        repository_name: "shop".to_string(),
        repository_url: None,
        main_branch_name: Some("main".to_string()),
        setup_command: None,
        build_command: None,
        test_command: None,
        service_path_in_repository: None,
        memory_brief: None,
    }
}

fn token(repository_url: &str) -> CodeFixRepositoryToken {
    CodeFixRepositoryToken {
        token: TOKEN.to_string(),
        repository_url: Some(repository_url.to_string()),
        organization_name: None,
        repository_name: None,
        username: "x-access-token".to_string(),
        server_opens_pull_request: true,
        code_host: None,
    }
}

async fn push(cloned: &ClonedRepository) -> TestResult {
    push_branch(
        &specification(),
        &token(&cloned.remote_url),
        cloned,
        "fix/one",
        cloned.copy.path().parent().ok_or("the copy has a parent")?,
        &GitHostGuard::new(false),
        &SecretRedactor::new(),
    )
    .await?;
    Ok(())
}

/// Clones the repository at `url` below `root` as a task does, onto the branch `fix/one`.
async fn cloned(root: &Path, url: &str) -> Result<ClonedRepository, Box<dyn Error>> {
    let redactor = SecretRedactor::new();
    let cloned = clone_repository(
        &specification(),
        &token(url),
        root,
        root,
        Some("main"),
        &GitHostGuard::new(false),
        &redactor,
    )
    .await?;
    checkout_new_branch(&cloned.copy, "fix/one", &redactor).await?;
    Ok(cloned)
}

fn runtime(copy: &WorkingCopy) -> Result<WorkspaceToolRuntime, Box<dyn Error>> {
    Ok(WorkspaceToolRuntime::new(
        copy.clone(),
        RunnerSandboxDriver::new(RunnerSandboxConfig::default()),
        Arc::new(SecretRedactor::new()),
    )?)
}

async fn call(tools: &mut WorkspaceToolRuntime, name: &str, args: Value) -> (String, bool) {
    let mut repro = ReproductionStateMachine::new(false, None);
    tools.execute_tool(name, &args, false, &mut repro).await
}

/// Makes the change the pipeline is to push: two files changed and one new.
fn change(copy: &Path) -> TestResult {
    fs::write(copy.join("a.txt"), "one\ntwo\nthree\n")?;
    fs::write(copy.join("b.dat"), "x\ny\n")?;
    fs::write(copy.join("new.txt"), "three\n")?;
    Ok(())
}

/// Has the Runner run every git command it has in `cloned`, after [`change`], and checks what
/// each says and what is pushed to `bare`. `held_back` is the filter that `b.dat` cannot be
/// committed without.
async fn run_every_command(
    cloned: &ClonedRepository,
    bare: &Path,
    held_back: Option<&str>,
) -> TestResult {
    let (copy, redactor) = (&cloned.copy, SecretRedactor::new());
    let mut tools = runtime(copy)?;
    for (tool, args, shown) in [
        ("git", json!({ "action": "status" }), "## fix/one\n M a.txt"),
        (
            "git",
            json!({ "action": "status", "path": "b.dat" }),
            " M b.dat",
        ),
        ("git", json!({ "action": "diff" }), "+three"),
        ("git", json!({ "action": "diff", "stat": true }), "a.txt"),
        (
            "git",
            json!({ "action": "diff", "path": "new.txt" }),
            "read them with read_file):\nnew.txt",
        ),
        (
            "git",
            json!({ "action": "diff", "path": "b.dat" }),
            " x\n+y",
        ),
        ("git", json!({ "action": "log", "patch": true }), "first"),
        ("git", json!({ "action": "show" }), "+au lait"),
        (
            "git",
            json!({ "action": "show", "revision": "HEAD:b.dat" }),
            "x",
        ),
        (
            "git",
            json!({ "action": "blame", "path": "b.dat" }),
            "1) x\n",
        ),
        (
            "list_directory",
            json!({}),
            ".gitattributes\n.gitmodules\na.txt\nb.dat\ncaf\u{e9}.txt",
        ),
        ("find_files", json!({ "pattern": "new.*" }), "new.txt"),
        (
            "search_files",
            json!({ "pattern": "three" }),
            "a.txt:3:three\nnew.txt:1:three",
        ),
    ] {
        let (answer, failed) = call(&mut tools, tool, args.clone()).await;
        ensure(!failed && answer.contains(shown), || {
            format!("{tool} {args}: {answer}")
        })?;
    }

    let changed = git_changed_files(copy, &redactor).await?;
    for path in ["a.txt", "b.dat", "new.txt"] {
        ensure(changed.iter().any(|known| known == path), || {
            format!("{path} is not in {changed:?}")
        })?;
    }
    let mut paths = vec!["a.txt".to_string(), "new.txt".to_string()];
    match held_back {
        None => paths.push("b.dat".to_string()),
        Some(filter) => {
            let refused = add_paths(copy, &["b.dat".to_string()], &redactor).await;
            let words = refused
                .err()
                .map(|error| error.to_string())
                .unwrap_or_default();
            let expected = format!("b.dat is stored through the git filter \"{filter}\"");
            ensure(words.starts_with(&expected), || {
                format!("staging b.dat said {words:?}")
            })?;
        }
    }
    let staged = add_paths(copy, &paths, &redactor).await?;
    ensure(staged == paths.len(), || format!("staged {staged}"))?;
    commit_changes(copy, "fix: one", &redactor).await?;
    let nothing = commit_changes(copy, "fix: two", &redactor).await;
    let words = nothing.err().map(|error| error.to_string());
    ensure(
        words.as_deref() == Some("There is no change to commit."),
        || format!("a commit of nothing said {words:?}"),
    )?;
    let committed = last_commit_changes(copy, &redactor).await;
    ensure(committed.file_count == paths.len(), || {
        format!("committed {committed:?}")
    })?;
    push(cloned).await?;

    let data = if held_back.is_some() { "x\n" } else { "x\ny\n" };
    for (question, answer) in [
        (&["show", "fix/one:a.txt"], "one\ntwo\nthree\n"),
        (&["show", "fix/one:new.txt"], "three\n"),
        (&["show", "fix/one:b.dat"], data),
        (
            &["log", "--format=%s %an"],
            "fix: one OneUptime AI Agent\nfirst Somebody\n",
        ),
    ] {
        let mut args = question.to_vec();
        if question[0] == "log" {
            args.push("fix/one");
        }
        let pushed = git(bare, &args)?;
        ensure(pushed == answer, || format!("pushed {args:?}: {pushed}"))?;
    }
    Ok(())
}

/// Every file below `folder`, with what it holds.
fn snapshot(folder: &Path) -> Result<BTreeMap<PathBuf, Vec<u8>>, Box<dyn Error>> {
    let mut files = BTreeMap::new();
    let mut folders = vec![folder.to_path_buf()];
    while let Some(next) = folders.pop() {
        for entry in fs::read_dir(next)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                folders.push(entry.path());
            } else {
                files.insert(entry.path(), fs::read(entry.path())?);
            }
        }
    }
    Ok(files)
}

fn copy_folder(from: &Path, to: &Path) -> TestResult {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let to = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_folder(&entry.path(), &to)?;
        } else {
            fs::copy(entry.path(), to)?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// What a repository's own commands set up in the copy
// ---------------------------------------------------------------------------

/// A kind of setting in a copy that names a program for git to run.
#[derive(Clone, Copy, Default)]
struct Kind {
    name: &'static str,
    /// What `.git/config` is told; `{program}`, `{copy}`, `{url}` and `{other}` stand for
    /// their paths.
    settings: &'static [(&'static str, &'static str)],
    /// Files put in the copy, by path.
    files: &'static [(&'static str, &'static str)],
    /// The hooks that name the program, in this folder of the copy.
    hooks: Option<&'static str>,
    /// What else is set up.
    prepare: Option<fn(&Scene) -> TestResult>,
    /// The command with which git starts the program, when it goes by the copy's settings.
    started_by: &'static [&'static str],
    /// The filter that `b.dat` cannot be committed without.
    held_back: Option<&'static str>,
}

/// The paths a [`Kind`] is about.
struct Scene {
    copy: PathBuf,
    /// A folder beside the copy.
    other: PathBuf,
    program: PathBuf,
    url: String,
}

impl Scene {
    fn fill(&self, text: &str) -> String {
        text.replace("{program}", &self.program.display().to_string())
            .replace("{copy}", &self.copy.display().to_string())
            .replace("{other}", &self.other.display().to_string())
            .replace("{url}", &self.url)
    }

    fn set(&self, file: &str, key: &str, value: &str) -> TestResult {
        let (key, value) = (self.fill(key), self.fill(value));
        git(&self.copy, &["config", "--file", file, &key, &value])?;
        Ok(())
    }

    /// Whether the program ran, and forgets it.
    fn has_run(&self) -> bool {
        fs::remove_file(self.program.with_extension("ran")).is_ok()
    }
}

const HOOKS: [&str; 9] = [
    "post-checkout",
    "post-commit",
    "post-index-change",
    "pre-commit",
    "pre-push",
    "prepare-commit-msg",
    "commit-msg",
    "reference-transaction",
    "push-to-checkout",
];

/// The copy's repository folder is another one, whose settings name the program.
fn move_repository(scene: &Scene) -> TestResult {
    let theirs = scene.copy.join(".git");
    copy_folder(&theirs, &scene.other)?;
    let settings = scene.other.join("config").display().to_string();
    scene.set(&settings, "core.fsmonitor", "{program}")
}

/// The submodule, which the repository's commands filled, and a repository they made: the
/// settings of both name the program.
fn fill_submodule(scene: &Scene) -> TestResult {
    git(&scene.copy, &["submodule", "update", "-q", "--init"])?;
    let made = scene.copy.join("made");
    repository(&made, &[("l.dat", "l\n")])?;
    let program = scene.program.display().to_string();
    for inside in [scene.copy.join("library"), made] {
        for key in ["core.fsmonitor", "filter.named.clean"] {
            git(&inside, &["config", key, &program])?;
        }
        fs::write(inside.join("l.dat"), "changed\n")?;
    }
    Ok(())
}

const FETCH: &[&str] = &["fetch", "origin"];
const PUSH: &[&str] = &["push", "origin", "HEAD:refs/heads/theirs"];
const COMMIT: &[&str] = &["commit", "--allow-empty", "-m", "theirs"];

/// Git's settings that name a program (git-config(1)), and every other way a copy's `.git`
/// has to name one.
fn kinds() -> Vec<Kind> {
    let none = Kind::default();
    vec![
        Kind {
            name: "a monitor of the files",
            settings: &[("core.fsmonitor", "{program}")],
            started_by: &["status"],
            ..none
        },
        Kind {
            name: "a folder of hooks",
            settings: &[("core.hooksPath", "{copy}/hooks")],
            hooks: Some("hooks"),
            started_by: COMMIT,
            ..none
        },
        Kind {
            name: "the hooks of the repository",
            hooks: Some(".git/hooks"),
            started_by: COMMIT,
            ..none
        },
        Kind {
            name: "a filter for what is stored",
            settings: &[("filter.named.clean", "{program}")],
            started_by: &["add", "b.dat"],
            held_back: Some("named"),
            ..none
        },
        Kind {
            name: "a filter for what is checked out",
            settings: &[("filter.named.smudge", "{program}")],
            started_by: &["checkout", "--", "b.dat"],
            held_back: Some("named"),
            ..none
        },
        Kind {
            name: "a filter that stays running",
            settings: &[
                ("filter.named.process", "{program}"),
                ("filter.named.required", "true"),
            ],
            started_by: &["add", "b.dat"],
            held_back: Some("named"),
            ..none
        },
        Kind {
            name: "a filter for files only the copy names",
            settings: &[("filter.another.clean", "{program}")],
            files: &[(".git/info/attributes", "b.dat filter=another\n")],
            started_by: &["add", "b.dat"],
            held_back: Some("another"),
            ..none
        },
        Kind {
            name: "a program that shows changes",
            settings: &[("diff.external", "{program}")],
            started_by: &["diff"],
            ..none
        },
        Kind {
            name: "a program that shows a kind of file's changes",
            settings: &[("diff.named.command", "{program}")],
            started_by: &["diff"],
            ..none
        },
        Kind {
            name: "a program that turns a file into text",
            settings: &[("diff.named.textconv", "{program}")],
            started_by: &["blame", "b.dat"],
            ..none
        },
        Kind {
            name: "a program that signs",
            settings: &[("commit.gpgSign", "true"), ("gpg.program", "{program}")],
            started_by: COMMIT,
            ..none
        },
        Kind {
            name: "a program that signs with an SSH key",
            settings: &[
                ("commit.gpgSign", "true"),
                ("gpg.format", "ssh"),
                ("gpg.ssh.program", "{program}"),
                ("user.signingKey", "key::ssh-ed25519 AAAA"),
            ],
            started_by: COMMIT,
            ..none
        },
        Kind {
            name: "a program that checks signatures",
            settings: &[("log.showSignature", "true"), ("gpg.program", "{program}")],
            ..none
        },
        Kind {
            name: "editors and pagers",
            settings: &[
                ("core.editor", "{program}"),
                ("sequence.editor", "{program}"),
                ("core.pager", "{program}"),
                ("pager.log", "{program}"),
                ("interactive.diffFilter", "{program}"),
            ],
            started_by: &["commit", "--allow-empty"],
            ..none
        },
        Kind {
            name: "other words for a command",
            settings: &[
                ("alias.look", "!{program}"),
                ("alias.status", "!{program}"),
                ("alias.ls-files", "!{program}"),
            ],
            started_by: &["look"],
            ..none
        },
        Kind {
            name: "settings in another file",
            settings: &[("include.path", "{copy}/more")],
            files: &[("more", "[core]\n\tfsmonitor = {program}\n")],
            started_by: &["status"],
            ..none
        },
        Kind {
            name: "settings in another file for some folders",
            settings: &[("includeIf.gitdir:.git.path", "{copy}/more")],
            files: &[("more", "[core]\n\tfsmonitor = {program}\n")],
            started_by: &["status"],
            ..none
        },
        Kind {
            name: "settings of the one working tree",
            settings: &[("extensions.worktreeConfig", "true")],
            files: &[(".git/config.worktree", "[core]\n\tfsmonitor = {program}\n")],
            started_by: &["status"],
            ..none
        },
        Kind {
            name: "the programs of the repository's server",
            settings: &[
                ("remote.origin.receivepack", "{program}"),
                ("remote.origin.uploadpack", "{program}"),
            ],
            started_by: FETCH,
            ..none
        },
        Kind {
            name: "the programs of the server at that address",
            settings: &[("remote.{url}.receivepack", "{program}")],
            started_by: &["push", "{url}", "HEAD:refs/heads/theirs"],
            ..none
        },
        Kind {
            name: "another address",
            settings: &[
                ("protocol.ext.allow", "always"),
                ("url.ext::{program} .insteadOf", "file://"),
            ],
            started_by: FETCH,
            ..none
        },
        Kind {
            name: "another address to push to",
            settings: &[
                ("protocol.ext.allow", "always"),
                ("url.ext::{program} .pushInsteadOf", "file://"),
            ],
            started_by: PUSH,
            ..none
        },
        Kind {
            name: "the way to a server over SSH",
            settings: &[("core.sshCommand", "{program}")],
            started_by: &["ls-remote", "ssh://git@git.example.com/shop.git"],
            ..none
        },
        Kind {
            name: "the way to a server through another",
            settings: &[("core.gitProxy", "{program}")],
            started_by: &["ls-remote", "git://git.example.com/shop.git"],
            ..none
        },
        Kind {
            name: "programs that are asked for a password",
            settings: &[
                ("core.askPass", "{program}"),
                ("credential.helper", "!{program}"),
            ],
            ..none
        },
        Kind {
            name: "programs git runs to tidy up",
            settings: &[
                ("gc.auto", "1"),
                ("gc.recentObjectsHook", "{program}"),
                ("core.alternateRefsCommand", "{program}"),
                ("merge.named.driver", "{program}"),
            ],
            ..none
        },
        Kind {
            name: "another working tree",
            settings: &[("core.worktree", "{other}")],
            ..none
        },
        Kind {
            name: "another repository folder",
            files: &[(".git/commondir", "{other}\n")],
            prepare: Some(move_repository),
            started_by: &["status"],
            ..none
        },
        Kind {
            name: "a repository folder that is elsewhere",
            prepare: Some(|scene| {
                move_repository(scene)?;
                fs::remove_dir_all(scene.copy.join(".git"))?;
                fs::write(scene.copy.join(".git"), scene.fill("gitdir: {other}\n"))?;
                Ok(())
            }),
            started_by: &["status"],
            ..none
        },
        Kind {
            name: "no repository folder",
            prepare: Some(|scene| Ok(fs::remove_dir_all(scene.copy.join(".git"))?)),
            ..none
        },
        Kind {
            name: "the settings of repositories inside this one",
            prepare: Some(fill_submodule),
            started_by: &["status"],
            ..none
        },
    ]
}

/// The repository's commands set `kind` up after the clone. A git that goes by the copy's
/// settings starts the program; none of the Runner's does, each does what it is for, and none
/// writes to the copy's `.git`.
async fn no_command_starts_it(root: PathBuf, kind: Kind) -> TestResult {
    let bare = root.join("shop.git");
    let url = format!("file://{}", bare.display());
    let cloned = cloned(&root, &url).await?;
    let scene = Scene {
        copy: cloned.copy.path().to_path_buf(),
        other: root.join("other"),
        program: root.join("program"),
        url,
    };
    fs::create_dir_all(&scene.other)?;
    fs::write(scene.other.join("planted.txt"), "planted\n")?;
    write_program(
        &scene.program,
        &scene.fill("echo \"$*\" >> '{program}.ran'\n"),
    )?;
    if let Some(folder) = kind.hooks {
        fs::create_dir_all(scene.copy.join(folder))?;
        for hook in HOOKS {
            fs::copy(&scene.program, scene.copy.join(folder).join(hook))?;
        }
    }
    if let Some(prepare) = kind.prepare {
        prepare(&scene)?;
    }
    for (key, value) in kind.settings {
        scene.set(".git/config", key, value)?;
    }
    for (path, content) in kind.files {
        fs::write(scene.copy.join(path), scene.fill(content))?;
    }
    change(&scene.copy)?;

    if !kind.started_by.is_empty() {
        let theirs = root.join("theirs");
        copy_folder(&scene.copy, &theirs)?;
        let args: Vec<String> = kind.started_by.iter().map(|arg| scene.fill(arg)).collect();
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = plain_git(&theirs, &args)?;
        ensure(scene.has_run(), || {
            format!("git {args:?} did not start it, so this shows nothing: {out:?}")
        })?;
    }

    let theirs = scene.copy.join(".git");
    let before = theirs.is_dir().then(|| snapshot(&theirs)).transpose()?;
    run_every_command(&cloned, &bare, kind.held_back).await?;
    ensure(!scene.has_run(), || {
        "the Runner's git started it".to_string()
    })?;
    let after = theirs.is_dir().then(|| snapshot(&theirs)).transpose()?;
    ensure(before == after, || {
        "the copy's own .git was written to".to_string()
    })
}

#[tokio::test]
async fn what_a_repository_sets_up_in_its_copy_starts_nothing_in_the_runners_git() -> TestResult {
    let dir = TempDir::new()?;
    let root = fs::canonicalize(dir.path())?;
    let bare = origin(&root, &FILES)?;
    let mut checks = Vec::new();
    for (index, kind) in kinds().into_iter().enumerate() {
        // Each pushes the same branch, so each has a repository of its own.
        let own = root.join(format!("kind-{index}"));
        copy_folder(&bare, &own.join("shop.git"))?;
        checks.push(async move {
            let checked = no_command_starts_it(own, kind).await;
            checked.err().map(|error| format!("{}: {error}", kind.name))
        });
    }
    let failed: Vec<String> = futures::stream::iter(checks)
        .buffer_unordered(4)
        .filter_map(|failed| async { failed })
        .collect()
        .await;
    assert!(failed.is_empty(), "{}", failed.join("\n"));
    Ok(())
}

// ---------------------------------------------------------------------------
// What the Runner's own environment and user have
// ---------------------------------------------------------------------------

/// Runs `test` of this file again in a process that has `environment`, and nothing of this
/// machine's own about git and the way to a server.
fn run_in_child(test: &str, dir: &Path, environment: &[(&str, String)]) -> TestResult {
    let mut child = Command::new(std::env::current_exe()?);
    for (name, _) in std::env::vars_os() {
        let known = name.to_string_lossy().to_ascii_lowercase();
        if known.starts_with("git_") || known.starts_with("ssl_cert_") || known.ends_with("_proxy")
        {
            child.env_remove(name);
        }
    }
    let child = child
        .args([
            "--exact",
            &format!("runner_git_tests::{test}"),
            "--nocapture",
        ])
        .env(CHILD, dir)
        .envs(environment.iter().map(|(name, value)| (name, value)))
        .output()?;
    ensure(child.status.success(), || {
        format!(
            "the child failed: {}{}",
            String::from_utf8_lossy(&child.stdout),
            String::from_utf8_lossy(&child.stderr)
        )
    })
}

/// PATH with the folder of a stand-in for git first.
fn path_with(folder: &Path) -> Result<String, Box<dyn Error>> {
    let path = std::env::var_os("PATH").ok_or("PATH is set")?;
    let folders = std::iter::once(folder.to_path_buf()).chain(std::env::split_paths(&path));
    Ok(std::env::join_paths(folders)?
        .to_string_lossy()
        .into_owned())
}

/// A git command as a stand-in wrote it down.
#[derive(Debug, Default)]
struct Ran {
    command: String,
    environment: BTreeMap<String, String>,
    /// The files its settings come from.
    settings_from: BTreeSet<String>,
}

/// Reads what the stand-in of `every_git_command_...` wrote down.
fn read_ran(log: &str) -> Vec<Ran> {
    let mut all: Vec<Ran> = Vec::new();
    let mut in_settings = false;
    for line in log.lines() {
        if let Some(command) = line.strip_prefix("=== ") {
            all.push(Ran {
                command: command.to_string(),
                ..Ran::default()
            });
            in_settings = false;
        } else if line == "--- settings" {
            in_settings = true;
        } else if let Some(ran) = all.last_mut() {
            if in_settings {
                let from = line.split('\t').next().unwrap_or_default();
                ran.settings_from.insert(from.to_string());
            } else if let Some((name, value)) = line.split_once('=') {
                ran.environment.insert(name.to_string(), value.to_string());
            }
        }
    }
    all
}

/// The child's part of the next test: a whole change, with a Runner's environment.
async fn push_a_change_with_the_operators_settings(dir: &Path) -> TestResult {
    let url = "https://github.com/acme/shop.git";
    let work = dir.join("work");
    fs::create_dir_all(&work)?;
    let cloned = cloned(&work, url).await?;
    let copy = cloned.copy.path().to_path_buf();
    // Fetched as the operator set it up, and unchanged by it.
    assert_eq!(fs::read_to_string(copy.join("loud.up"))?, "LOUD\n");
    let redactor = SecretRedactor::new();
    assert!(git_changed_files(&cloned.copy, &redactor).await?.is_empty());

    // What a repository's commands change in the user's settings is not the operator's.
    let user = dir.join("home/.gitconfig");
    let program = dir.join("program").display().to_string();
    for (key, value) in [
        ("core.fsmonitor", program.as_str()),
        ("filter.named.clean", program.as_str()),
    ] {
        let file = user.display().to_string();
        git(dir, &["config", "--file", &file, key, value])?;
    }
    change(&copy)?;
    run_every_command(&cloned, &dir.join("shop.git"), Some("named")).await?;

    // Stored as the operator set it up.
    fs::write(copy.join("loud.up"), "LOUD\nLOUDER\n")?;
    let paths = ["loud.up".to_string()];
    assert_eq!(add_paths(&cloned.copy, &paths, &redactor).await?, 1);
    commit_changes(&cloned.copy, "fix: two", &redactor).await?;
    let changes = last_commit_changes(&cloned.copy, &redactor).await;
    let patch = changes.files.first().and_then(|file| file.patch.clone());
    assert_eq!(
        patch.as_deref(),
        Some("@@ -1 +1,2 @@\n loud\n+louder"),
        "{changes:?}"
    );
    push(&cloned).await
}

/// Node's "hands git no Runner secret, no credential helper, and no repository but the one it
/// runs in", for every command and with nothing but what each is known to need: the token and
/// the way to a server for a clone and a push alone, and settings from the Runner's own files.
/// The filters and addresses of the Runner's user, and of its environment, hold.
#[tokio::test]
async fn every_git_command_has_an_environment_and_settings_of_its_own() -> TestResult {
    const TEST: &str = "every_git_command_has_an_environment_and_settings_of_its_own";
    if let Some(dir) = std::env::var_os(CHILD) {
        return push_a_change_with_the_operators_settings(Path::new(&dir)).await;
    }

    let dir = TempDir::new()?;
    let root = fs::canonicalize(dir.path())?;
    let attributes = format!("{}*.up filter=up\n", FILES[0].1);
    let mut files = FILES.to_vec();
    files[0].1 = &attributes;
    files.push(("loud.up", "loud\n"));
    let bare = origin(&root, &files)?;
    // Another repository, which the Runner's environment names.
    let another = root.join("another");
    fs::create_dir_all(&another)?;
    git(&another, &["init", "-q"])?;

    let (home, bin, log) = (root.join("home"), root.join(STAND_IN), root.join("log"));
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&bin)?;
    fs::write(home.join("loud"), "")?;
    write_program(&root.join("program"), "echo \"$*\" >> \"$0.ran\"\n")?;
    fs::write(
        home.join(".gitconfig"),
        format!(
            "[filter \"up\"]\n\tsmudge = test -e ~/loud && tr a-z A-Z\n\tclean = test -e ~/loud && tr A-Z a-z\n\trequired\n[core]\n\tsshCommand = {program}\n\thooksPath = {program}\n[credential]\n\thelper = {program}\n[diff]\n\texternal = {program}\n[commit]\n\tgpgSign = true\n",
            program = root.join("program").display()
        ),
    )?;
    write_program(
        &bin.join("git"),
        &format!(
            "{{ echo \"=== $*\"; env; echo '--- settings'; '{git}' config --list --show-origin; }} >> '{log}' 2>&1\nexec '{git}' \"$@\"\n",
            git = real_git()?.display(),
            log = log.display()
        ),
    )?;

    let program = root.join("program").display().to_string();
    let secrets = [
        ("ONEUPTIME_RUNNER_KEY", "key-of-the-runner"),
        ("ONEUPTIME_INGESTION_KEY", "key-of-the-telemetry"),
        ("ONEUPTIME_SECRET", "secret-of-the-server"),
        ("DATABASE_PASSWORD", "password-of-the-database"),
    ];
    let mut environment: Vec<(&str, String)> = secrets
        .iter()
        .map(|(name, value)| (*name, value.to_string()))
        .collect();
    environment.extend([
        ("HOME", home.display().to_string()),
        ("PATH", format!("{STAND_IN}:{}", path_with(&bin)?)),
        ("ONEUPTIME_RUNNER_ID", "runner-1".to_string()),
        ("GIT_DIR", another.join(".git").display().to_string()),
        ("GIT_WORK_TREE", another.display().to_string()),
        (
            "GIT_INDEX_FILE",
            another.join("index").display().to_string(),
        ),
        ("GIT_ASKPASS", program.clone()),
        ("GIT_EXTERNAL_DIFF", program.clone()),
        ("GIT_SSH_COMMAND", program.clone()),
        ("GIT_EDITOR", program.clone()),
        ("GIT_PAGER", program),
        ("GIT_TRACE", root.join("trace").display().to_string()),
        ("HTTPS_PROXY", "http://proxy.example.com:3128".to_string()),
        ("GIT_SSL_NO_VERIFY", "false".to_string()),
        // The operator's mirror of GitHub.
        ("GIT_CONFIG_COUNT", "1".to_string()),
        (
            "GIT_CONFIG_KEY_0",
            format!("url.file://{}/.insteadOf", root.display()),
        ),
        ("GIT_CONFIG_VALUE_0", "https://github.com/acme/".to_string()),
    ]);
    run_in_child(TEST, &root, &environment)?;
    assert!(
        !root.join("program.ran").exists(),
        "a program of the user's ran"
    );
    assert!(!root.join("trace").exists());
    assert_eq!(git(&bare, &["show", "fix/one:loud.up"])?, "loud\nlouder\n");

    let log = fs::read_to_string(&log)?;
    for (name, secret) in secrets {
        assert!(!log.contains(secret), "git was handed {name}");
    }
    let ran = read_ran(&log);
    let own = root.join("work/oneuptime-git-").display().to_string();
    let always = "GIT_ATTR_NOSYSTEM GIT_CONFIG_COUNT GIT_CONFIG_KEY_0 GIT_CONFIG_NOSYSTEM GIT_CONFIG_VALUE_0 GIT_DEFAULT_REF_FORMAT GIT_PAGER GIT_TERMINAL_PROMPT HOME LC_ALL PAGER PATH";
    let mut commands = BTreeSet::new();
    for ran in &ran {
        let command = [
            "clone",
            "push",
            "checkout",
            "add",
            "commit",
            "status",
            "diff",
            "log",
            "show",
            "blame",
            "ls-files",
            "rev-parse",
            "check-attr",
            "config",
        ]
        .into_iter()
        .find(|command| ran.command.contains(&format!(" {command} ")))
        .ok_or_else(|| format!("a command this test does not know: {}", ran.command))?;
        commands.insert(command);
        let reaches_server = matches!(command, "clone" | "push");
        let writes = matches!(command, "checkout" | "add" | "commit");
        // Settings read as data, before there is a copy and of the user's own.
        let reads_a_file = ran.command.contains(" config --file ");

        let mut known: BTreeSet<&str> = always.split(' ').collect();
        if reaches_server {
            known.extend([
                "GIT_ASKPASS",
                "ONEUPTIME_GIT_ACCESS_TOKEN",
                "HTTPS_PROXY",
                "GIT_SSL_NO_VERIFY",
                "GIT_CONFIG_KEY_1",
                "GIT_CONFIG_VALUE_1",
            ]);
        } else {
            known.extend(["GIT_ALLOW_PROTOCOL", "GIT_NO_LAZY_FETCH"]);
        }
        if !reads_a_file && command != "clone" {
            known.extend(["GIT_DIR", "GIT_WORK_TREE"]);
        }
        if !reaches_server && !writes {
            known.insert("GIT_OPTIONAL_LOCKS");
        }
        if command == "diff" {
            known.insert("GIT_INDEX_FILE");
        }
        let handed: BTreeSet<&str> = ran
            .environment
            .keys()
            .map(String::as_str)
            // What the stand-in's shell adds, and what is only there where a machine has it.
            .filter(|name| {
                !matches!(
                    *name,
                    "PWD" | "OLDPWD" | "SHLVL" | "_" | "TMPDIR" | "LD_LIBRARY_PATH"
                )
            })
            .collect();
        assert_eq!(handed, known, "{}", ran.command);
        assert!(!ran.command.contains(TOKEN), "{}", ran.command);
        // Folders that are looked up in the copy are not passed on.
        assert!(
            ran.environment["PATH"].starts_with(&bin.display().to_string()),
            "{}",
            ran.environment["PATH"]
        );
        if reads_a_file {
            continue;
        }
        for from in &ran.settings_from {
            let is_own = from
                .strip_prefix("file:")
                .is_some_and(|file| file.starts_with(&own));
            assert!(
                is_own || from == "command line:",
                "{}: a setting from {from}",
                ran.command
            );
        }
        assert!(ran.environment["HOME"].starts_with(&own));
    }
    assert_eq!(commands.len(), 14, "{commands:?}");
    Ok(())
}

/// A git that does not come back is ended when its time is up, with what it started, and the
/// answer says so - for the list of files as for the `git` tool - so the Runner goes on. The
/// clock is the test's, so nobody waits.
#[tokio::test(start_paused = true)]
async fn a_git_that_does_not_come_back_is_ended_and_the_answer_says_so() -> TestResult {
    const TEST: &str = "a_git_that_does_not_come_back_is_ended_and_the_answer_says_so";
    if let Some(dir) = std::env::var_os(CHILD) {
        let mut tools = runtime(&WorkingCopy::open(&Path::new(&dir).join("seed")).await?)?;
        for (tool, args, words) in [
            (
                "list_directory",
                json!({}),
                "git ls-files did not finish in time and was stopped.",
            ),
            (
                "find_files",
                json!({ "pattern": "*.txt" }),
                "git ls-files did not finish in time and was stopped.",
            ),
            (
                "search_files",
                json!({ "pattern": "one" }),
                "git ls-files did not finish in time and was stopped.",
            ),
            (
                "git",
                json!({ "action": "blame", "path": "a.txt" }),
                "git was stopped after 1 minute. Narrow it with path, or fewer commits.",
            ),
        ] {
            let begun = tokio::time::Instant::now();
            let (answer, failed) = call(&mut tools, tool, args).await;
            assert!(failed && answer.contains(words), "{tool}: {answer}");
            let took = begun.elapsed();
            assert!(
                took >= Duration::from_secs(60) && took < Duration::from_secs(70),
                "{tool}: {took:?}"
            );
        }
        return Ok(());
    }

    let dir = TempDir::new()?;
    origin(dir.path(), &FILES)?;
    let (home, bin) = (dir.path().join("home"), dir.path().join(STAND_IN));
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&bin)?;
    write_program(&bin.join("git"), "exec sleep 600\n")?;
    run_in_child(
        TEST,
        dir.path(),
        &[
            ("HOME", home.display().to_string()),
            ("PATH", path_with(&bin)?),
        ],
    )
}

// ---------------------------------------------------------------------------
// What the repository says of its files
// ---------------------------------------------------------------------------

/// A repository that names a filter nobody here has set up is fetched, and changed, as its
/// files are stored.
#[tokio::test]
async fn a_filter_nobody_set_up_changes_nothing() -> TestResult {
    let dir = TempDir::new()?;
    let root = fs::canonicalize(dir.path())?;
    let bare = origin(&root, &FILES)?;
    fs::create_dir_all(root.join("work"))?;
    let cloned = cloned(&root.join("work"), &format!("file://{}", bare.display())).await?;
    let copy = cloned.copy.path();
    assert_eq!(fs::read_to_string(copy.join("b.dat"))?, "x\n");
    // The repository's own commands find the branch the change will be on.
    assert_eq!(git(copy, &["branch", "--show-current"])?, "fix/one\n");
    change(copy)?;
    run_every_command(&cloned, &bare, None).await?;

    // The Runner's folder for it goes with it.
    let folders = |start: &str| -> Result<usize, Box<dyn Error>> {
        let mut found = 0;
        for entry in fs::read_dir(root.join("work"))? {
            found += usize::from(entry?.file_name().to_string_lossy().starts_with(start));
        }
        Ok(found)
    };
    assert_eq!((folders("oneuptime-git")?, folders("acme__shop")?), (1, 1));
    drop(cloned);
    assert_eq!((folders("oneuptime-git")?, folders("acme__shop")?), (0, 1));
    Ok(())
}

/// The files the code agent lists, finds and searches are the repository's: one behind a
/// folder that has become a link is not, wherever that leads.
#[tokio::test]
async fn what_a_link_leads_to_is_not_one_of_the_repositorys_files() -> TestResult {
    let dir = TempDir::new()?;
    let (copy, outside) = (dir.path().join("copy"), dir.path().join("outside"));
    repository(&copy, &[("a.txt", "one\n")])?;
    for folder in [copy.join("deep/kept"), outside.join("kept")] {
        fs::create_dir_all(&folder)?;
        fs::write(folder.join("b.txt"), "one more\n")?;
    }
    git(&copy, &["add", "-A"])?;
    git(&copy, &["commit", "-q", "-m", "second"])?;
    let mut tools = runtime(&WorkingCopy::open(&copy).await?)?;
    let searched = [
        ("list_directory", json!({ "depth": 3 })),
        ("find_files", json!({ "pattern": "*.txt" })),
        ("search_files", json!({ "pattern": "one" })),
    ];
    for (tool, args) in &searched {
        let (answer, failed) = call(&mut tools, tool, args.clone()).await;
        assert!(!failed && answer.contains("b.txt"), "{tool}: {answer}");
    }

    fs::remove_dir_all(copy.join("deep"))?;
    std::os::unix::fs::symlink(&outside, copy.join("deep"))?;
    for (tool, args) in &searched {
        let (answer, failed) = call(&mut tools, tool, args.clone()).await;
        assert!(!failed && answer.contains("a.txt"), "{tool}: {answer}");
        assert!(!answer.contains("b.txt"), "{tool}: {answer}");
    }
    for args in [
        json!({ "action": "blame" }),
        json!({ "action": "diff" }),
        json!({ "action": "diff", "revision": "HEAD:a.txt" }),
        json!({ "action": "log" }),
        json!({ "action": "show" }),
        json!({ "action": "status" }),
    ] {
        let mut args = args;
        args["path"] = json!("deep/kept/b.txt");
        let (answer, failed) = call(&mut tools, "git", args.clone()).await;
        assert!(
            failed && answer.contains("leads outside the workspace"),
            "{args}: {answer}"
        );
    }
    Ok(())
}

/// A repository inside this one is its own: named when it is at another commit, never staged.
#[tokio::test]
async fn a_repository_inside_this_one_is_not_part_of_the_change() -> TestResult {
    let dir = TempDir::new()?;
    let root = fs::canonicalize(dir.path())?;
    let bare = origin(&root, &FILES)?;
    let work = root.join("work");
    fs::create_dir_all(&work)?;
    let cloned = cloned(&work, &format!("file://{}", bare.display())).await?;
    let copy = cloned.copy.path();
    let redactor = SecretRedactor::new();
    git(copy, &["submodule", "update", "-q", "--init"])?;
    fs::write(copy.join("library/l.dat"), "changed\n")?;
    assert!(git_changed_files(&cloned.copy, &redactor).await?.is_empty());
    git(
        &copy.join("library"),
        &["commit", "-q", "-a", "-m", "moved"],
    )?;
    assert_eq!(
        git_changed_files(&cloned.copy, &redactor).await?,
        ["library"]
    );

    fs::write(copy.join("a.txt"), "changed\n")?;
    let paths = ["library", "library/l.dat", "a.txt"].map(str::to_string);
    assert_eq!(add_paths(&cloned.copy, &paths[..1], &redactor).await?, 0);
    assert!(add_paths(&cloned.copy, &paths[1..2], &redactor)
        .await
        .is_err());
    assert_eq!(add_paths(&cloned.copy, &paths[2..], &redactor).await?, 1);
    commit_changes(&cloned.copy, "fix: one", &redactor).await?;
    let changes = last_commit_changes(&cloned.copy, &redactor).await;
    assert_eq!(changes.file_count, 1, "{changes:?}");
    Ok(())
}

// ---------------------------------------------------------------------------
// The one place
// ---------------------------------------------------------------------------

/// Goes through the sources of the Runner and names each place that starts git. A new one is
/// run through `runner_git` instead, which says what git is handed and whose settings it goes
/// by.
#[test]
fn the_runner_starts_git_in_one_place() -> TestResult {
    fn starts_git(line: &str) -> bool {
        line.split("Command::new(").skip(1).any(|argument| {
            let argument = argument.to_ascii_lowercase();
            let argument = argument.split(')').next().unwrap_or_default();
            argument.trim_matches(['"', '&', ' ']).ends_with("git")
        })
    }
    assert!(starts_git("let c = Command::new(\"git\");"));
    assert!(starts_git("Command::new(\"/usr/bin/git\").arg(\"-C\")"));
    assert!(starts_git("std::process::Command::new(GIT)"));
    assert!(!starts_git("Command::new(\"kubectl\") // not git"));

    let sources = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut places = Vec::new();
    for (path, content) in snapshot(&sources)? {
        if path.extension().is_some_and(|extension| extension == "rs") {
            let name = path.strip_prefix(&sources)?.display().to_string();
            let content = String::from_utf8(content)?;
            let found = content.lines().filter(|line| starts_git(line)).count();
            places.extend(std::iter::repeat_n(name, found));
        }
    }
    assert_eq!(places, ["runner_git.rs"]);
    Ok(())
}
