//! What `oneuptime update` and `oneuptime rollback` fetch into a clone of one
//! commit, as the Docker Compose guide and the installer make it: the release,
//! and not the history behind it (#20761). git runs for real, and the commits
//! it brings are counted. `Tests/Ops/UpdateFetch.test.js` holds the npm
//! commands and the installer to the same.

use std::fs;
use std::path::{Path, PathBuf};

use ou_ops::rollback::{run as run_rollback, RollbackArgs};
use ou_ops::runner::{Command, Input, Runner, SystemRunner};
use ou_ops::update::{run as run_update, UpdateArgs};

use crate::common::{oneuptime_that_answers, Terminal, TestResult};
use crate::world::{context, ok, World, ROOMY_DF};

type Failure = Box<dyn std::error::Error>;

/// How many commits `main` gets before each release.
const CHANGES: usize = 40;

fn run(folder: &Path, program: &str, args: &[&str], input: &str) -> Result<String, Failure> {
    let finished = SystemRunner.run(
        &Command::new(program, args.iter().copied())
            .cwd(folder.to_path_buf())
            .stdin(Input::Bytes(input.as_bytes().to_vec())),
    );
    if finished.succeeded() {
        Ok(finished.stdout.trim().to_string())
    } else {
        Err(format!("{program} {}: {}", args.join(" "), finished.stderr).into())
    }
}

/// A commit of `branch`, as git fast-import reads it.
fn commit(branch: &str, parents: &str, files: &[(&str, &str)]) -> String {
    let mut text = format!(
        "commit refs/heads/{branch}\ncommitter Ann <ann@example.com> 1700000000 +0000\ndata 6\nchange\n{parents}"
    );
    for (path, contents) in files {
        text += &format!(
            "M 100644 inline {path}\ndata {}\n{contents}\n",
            contents.len()
        );
    }
    text
}

/// OneUptime's repository: `main`, and `release`, into which each release was
/// merged from `main` with all of `main` behind it.
struct Repository {
    folder: tempfile::TempDir,
}

impl Repository {
    /// With the release 18.8.0.
    fn new() -> Result<Self, Failure> {
        let folder = tempfile::tempdir()?;
        run(
            folder.path(),
            "git",
            &["init", "--quiet", "--bare", "--initial-branch=main"],
            "",
        )?;
        let repository = Self { folder };
        repository.release("18.8.0", true)?;
        Ok(repository)
    }

    fn release(&self, version: &str, is_first: bool) -> Result<(), Failure> {
        let (mains, before) = if is_first {
            ("", "from refs/heads/main\n")
        } else {
            (
                "from refs/heads/main^0\n",
                "from refs/heads/release^0\nmerge refs/heads/main\n",
            )
        };
        let mut stream = String::new();
        for change in 0..CHANGES {
            let parent = if change == 0 { mains } else { "" };
            let text = format!("{version} {change}");
            stream += &commit("main", parent, &[("change.txt", &text)]);
        }
        let package = format!("{{\n  \"version\": \"{version}\"\n}}\n");
        stream += &commit(
            "release",
            before,
            &[
                ("package.json", &package),
                ("config.example.env", "HOST=localhost\n"),
                ("Scripts/Install/WithConfig.sh", "\"$@\"\n"),
                (
                    "rust/crates/ou-db-pg/baseline/typeorm_migrations.tsv",
                    "1700000000000\tFirst1700000000000\n",
                ),
                (
                    "rust/crates/ou-db-pg/migrations/1800000000000-Own.sql",
                    "SELECT 1;\n",
                ),
            ],
        );
        stream += &format!("reset refs/tags/{version}\nfrom refs/heads/release\n\n");
        run(
            self.folder.path(),
            "git",
            &["fast-import", "--quiet", "--force"],
            &stream,
        )?;
        Ok(())
    }

    /// OneUptime installed in a clone of `release`, made with `option` too.
    async fn install(&self, option: &str) -> Result<Install, Failure> {
        let parent = tempfile::tempdir()?;
        let from = format!("file://{}", self.folder.path().display());
        run(
            parent.path(),
            "git",
            &[
                "clone",
                "--quiet",
                option,
                "--branch=release",
                &from,
                "oneuptime",
            ],
            "",
        )?;
        let install = Install {
            folder: parent.path().join("oneuptime"),
            _parent: parent,
        };
        fs::write(
            install.folder.join("config.env"),
            format!(
                "HOST=example.com\nAPP_TAG=release\nONEUPTIME_HTTP_PORT={}\nONEUPTIME_SKIP_PREFLIGHT=true\n",
                oneuptime_that_answers().await?
            ),
        )?;
        Ok(install)
    }
}

/// A server with OneUptime in a clone of it.
struct Install {
    folder: PathBuf,
    _parent: tempfile::TempDir,
}

impl Install {
    fn git(&self, args: &[&str]) -> Result<String, Failure> {
        run(&self.folder, "git", args, "")
    }

    /// The version of the files here, and how many commits git has.
    fn holds(&self) -> Result<(String, usize), Failure> {
        let package = fs::read_to_string(self.folder.join("package.json"))?;
        let commits = self.git(&["rev-list", "--count", "--all", "HEAD"])?;
        Ok((
            package.split('"').nth(3).unwrap_or_default().to_string(),
            commits.parse()?,
        ))
    }

    /// `oneuptime update [--to <to>]` while `running` runs: its exit code, and what it said.
    async fn update(&self, running: &str, to: Option<&str>) -> (i32, String) {
        let args = UpdateArgs {
            folder: self.folder.clone(),
            to: to.map(ToString::to_string),
            ..UpdateArgs::default()
        };
        let mut terminal = Terminal::default();
        let code = run_update(
            &args,
            &context(&server(running), &[]),
            &mut terminal.console(),
        )
        .await;
        (code, terminal.said())
    }

    /// `oneuptime rollback --to <to>`, as [`Self::update`].
    async fn roll_back(&self, running: &str, to: &str) -> (i32, String) {
        let args = RollbackArgs {
            folder: self.folder.clone(),
            to: Some(to.to_string()),
            ..RollbackArgs::default()
        };
        let mut terminal = Terminal::default();
        let code = run_rollback(
            &args,
            &context(&server(running), &[]),
            &mut terminal.console(),
        )
        .await;
        (code, terminal.said())
    }
}

/// A server whose app is `version`: Docker is a stand-in, git is not.
fn server(version: &str) -> World {
    World::real(&[
        (
            "docker inspect",
            ok(&format!(
                "[{{\"State\":{{\"Running\":true}},\"Config\":{{\"Env\":[\"APP_VERSION={version}\"]}}}}]\n"
            )),
        ),
        ("df -Pk", ok(ROOMY_DF)),
    ])
}

fn at(version: &str, commits: usize) -> (String, usize) {
    (version.to_string(), commits)
}

#[tokio::test]
async fn a_clone_of_one_commit_gets_each_release_alone() -> TestResult {
    for to in [None, Some("18.9.0"), Some("v18.9.0")] {
        let repository = Repository::new()?;
        let install = repository.install("--depth=1").await?;
        assert_eq!(install.holds()?, at("18.8.0", 1));
        repository.release("18.8.1", false)?;
        repository.release("18.9.0", false)?;

        let (code, said) = install.update("18.8.0", to).await;
        assert_eq!(code, 0, "{to:?}: {said}");
        assert!(
            said.contains("✓ OneUptime update complete (18.9.0)."),
            "{to:?}: {said}"
        );
        assert_eq!(install.holds()?, at("18.9.0", 2), "{to:?}");

        // Nothing new: nothing moves.
        let (code, said) = install.update("18.9.0", to).await;
        assert_eq!(code, 0, "{to:?}: {said}");
        assert_eq!(install.holds()?, at("18.9.0", 2), "{to:?}");

        // Back to a release this clone never had, then to one it has.
        let (code, said) = install.roll_back("18.9.0", "18.8.1").await;
        assert_eq!(code, 0, "{to:?}: {said}");
        assert_eq!(install.holds()?, at("18.8.1", 3), "{to:?}");
        let (code, said) = install.roll_back("18.8.1", "18.8.0").await;
        assert_eq!(code, 0, "{to:?}: {said}");
        assert_eq!(install.holds()?, at("18.8.0", 3), "{to:?}");
    }
    Ok(())
}

/// `APP_TAG` names a release after a rollback, and where one was picked, and the branch goes on
/// without it. Each of the two ways that are named then leads to the newest release.
#[tokio::test]
async fn a_release_that_app_tag_names_keeps_its_own_files() -> TestResult {
    for (tag, follow, to, then) in [
        ("18.8.0", "release", None, "release"),
        (
            "enterprise-18.8.0",
            "enterprise-release",
            Some("18.9.0"),
            "enterprise-18.9.0",
        ),
    ] {
        let repository = Repository::new()?;
        let install = repository.install("--depth=1").await?;
        let config = install.folder.join("config.env");
        let following = fs::read_to_string(&config)?;
        let with_tag =
            |tag: &str| following.replace("APP_TAG=release\n", &format!("APP_TAG={tag}\n"));
        fs::write(&config, with_tag(tag))?;

        // The branch is at that release still.
        let (code, said) = install.update("18.8.0", None).await;
        assert_eq!(code, 0, "{tag}: {said}");

        repository.release("18.9.0", false)?;
        let (code, said) = install.update("18.8.0", None).await;
        assert_eq!(code, 1, "{tag}: {said}");
        assert!(
            said.contains(&format!("✗ APP_TAG in config.env is {tag}, so 18.8.0's images run here, which this update would leave with 18.9.0's files. Nothing was changed. To update to the newest release and follow it from then on, set APP_TAG={follow} in config.env, then run oneuptime update. To move to one release and stay on it, run oneuptime update --to 18.9.0.")),
            "{tag}: {said}"
        );
        assert_eq!(install.holds()?.0, "18.8.0", "{tag}");
        assert_eq!(fs::read_to_string(&config)?, with_tag(tag));

        if to.is_none() {
            fs::write(&config, with_tag(follow))?;
        }
        let (code, said) = install.update("18.8.0", to).await;
        assert_eq!(code, 0, "{tag}: {said}");
        assert_eq!(install.holds()?.0, "18.9.0", "{tag}");
        assert_eq!(fs::read_to_string(&config)?, with_tag(then));
    }
    Ok(())
}

/// A copy of the folder has other times and inodes than git wrote down.
#[tokio::test]
async fn a_copied_checkout_moves_too() -> TestResult {
    let repository = Repository::new()?;
    let mut install = repository.install("--depth=1").await?;
    let parent = tempfile::tempdir()?;
    let copy = parent.path().join("copy");
    run(
        parent.path(),
        "cp",
        &[
            "-R",
            &install.folder.display().to_string(),
            &copy.display().to_string(),
        ],
        "",
    )?;
    install.folder = copy;
    repository.release("18.9.0", false)?;

    let (code, said) = install.update("18.8.0", None).await;
    assert_eq!(code, 0, "{said}");
    assert_eq!(install.holds()?, at("18.9.0", 2));
    Ok(())
}

#[tokio::test]
async fn a_commit_made_in_the_checkout_is_kept_and_stops_the_update() -> TestResult {
    let repository = Repository::new()?;
    let install = repository.install("--depth=1").await?;
    fs::write(install.folder.join("Notes.txt"), "ours\n")?;
    install.git(&["add", "Notes.txt"])?;
    install.git(&[
        "-c",
        "user.name=Ann",
        "-c",
        "user.email=ann@example.com",
        "commit",
        "--quiet",
        "--message=ours",
    ])?;
    let ours = install.git(&["rev-parse", "HEAD"])?;

    // Alone it is in no update's way.
    let (code, said) = install.update("18.8.0", None).await;
    assert_eq!(code, 0, "{said}");

    repository.release("18.9.0", false)?;
    let (code, said) = install.update("18.8.0", None).await;
    assert_eq!(code, 1, "{said}");
    assert!(said.contains("✗ git merge --ff-only failed: "), "{said}");
    assert!(
        said.contains(". Nothing was pulled or restarted."),
        "{said}"
    );
    assert_eq!(install.git(&["rev-parse", "HEAD"])?, ours);
    assert_eq!(install.holds()?, at("18.8.0", 3));
    Ok(())
}

#[tokio::test]
async fn a_release_that_is_not_there_brings_nothing() -> TestResult {
    let repository = Repository::new()?;
    let install = repository.install("--depth=1").await?;
    repository.release("18.9.0", false)?;

    let (code, said) = install.update("18.8.0", Some("18.9.9")).await;
    assert_eq!(code, 1, "{said}");
    assert!(
        said.contains("✗ OneUptime has no release 18.9.9 (git ls-remote --tags origin lists the ones it has), so nothing was changed."),
        "{said}"
    );
    assert_eq!(install.holds()?, at("18.8.0", 1));

    // No way to the repository: what is here can be picked, and no more.
    drop(repository);
    let (code, said) = install.update("18.8.0", Some("18.9.0")).await;
    assert_eq!(code, 1, "{said}");
    for line in [
        "! git ls-remote failed, so only the releases this checkout already has can be picked.",
        "✗ This checkout has no release 18.9.0 (git tag --list lists the ones it has), so nothing was changed.",
    ] {
        assert!(said.contains(line), "{line}: {said}");
    }
    let (code, said) = install.update("18.8.0", None).await;
    assert_eq!(code, 1, "{said}");
    assert!(
        said.contains("✗ Could not fetch updates from git: "),
        "{said}"
    );
    assert_eq!(install.holds()?, at("18.8.0", 1));
    Ok(())
}

/// A shallow clone on no branch, or on one that follows none, has nothing to fetch.
#[tokio::test]
async fn a_checkout_that_follows_no_branch_is_not_given_the_history() -> TestResult {
    let repository = Repository::new()?;
    let install = repository.install("--depth=1").await?;
    install.git(&["checkout", "--quiet", "--detach"])?;
    repository.release("18.9.0", false)?;

    let (code, said) = install.update("18.8.0", None).await;
    assert_eq!(code, 1, "{said}");
    assert!(
        said.contains("✗ Could not fetch updates from git: fatal: HEAD does not point to a branch"),
        "{said}"
    );
    assert_eq!(install.holds()?, at("18.8.0", 1));

    // A release that is asked for by its version comes all the same.
    let (code, said) = install.update("18.8.0", Some("18.9.0")).await;
    assert_eq!(code, 0, "{said}");
    assert_eq!(install.holds()?, at("18.9.0", 2));
    Ok(())
}

#[tokio::test]
async fn a_clone_with_its_history_keeps_all_of_it() -> TestResult {
    let repository = Repository::new()?;
    let install = repository.install("--no-single-branch").await?;
    assert_eq!(install.holds()?, at("18.8.0", CHANGES + 1));
    repository.release("18.9.0", false)?;
    let (code, said) = install.update("18.8.0", None).await;
    assert_eq!(code, 0, "{said}");
    assert_eq!(install.holds()?, at("18.9.0", 2 * (CHANGES + 1)));
    assert_eq!(install.git(&["tag", "--list"])?, "18.8.0\n18.9.0");
    Ok(())
}
