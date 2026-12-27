//! What an update or a rollback fetches with git: the release it moves to, and
//! no more, as `Scripts/Install/FetchRelease.js` (#20761).
//!
//! The Docker Compose guide and the installer clone one commit of the release
//! branch. git gives such a clone all that is behind a commit it fetches and
//! the clone lacks, and behind a release can be OneUptime's whole history,
//! 25 GB. So a clone without its history takes one commit at a time: the tip
//! of the branch it follows, or the tag of the release that was asked for,
//! once the remote's list of tags has it. Between two such commits git sees no
//! way forward, so the checkout then moves by a reset, unless a commit was
//! made in it.

use std::path::Path;

use crate::console::{Console, STOP, WARN};
use crate::runner::{Command, Finished, Runner};
use crate::update::{parse_version, ENTERPRISE_TAG_PREFIX};

/// Runs git with `args` in `folder`.
pub(crate) fn git(runner: &dyn Runner, folder: &Path, args: &[&str]) -> Finished {
    runner.run(&Command::new("git", args.iter().copied()).cwd(folder.to_path_buf()))
}

/// What git printed, trimmed, or `None` when it failed.
fn git_text(runner: &dyn Runner, folder: &Path, args: &[&str]) -> Option<String> {
    let finished = git(runner, folder, args);
    finished
        .succeeded()
        .then(|| finished.stdout.trim().to_string())
}

/// Whether the clone holds less than all of its history, as one of one commit does.
fn is_shallow_clone(runner: &dyn Runner, folder: &Path) -> bool {
    git_text(runner, folder, &["rev-parse", "--is-shallow-repository"]).as_deref() == Some("true")
}

/// Whether a commit was made in a shallow checkout. None was when a fetch
/// brought the commit it is at: its branch's upstream has it, as last fetched,
/// or the history held here begins at it, or it is a release's.
fn has_own_commits(runner: &dyn Runner, folder: &Path) -> bool {
    let is_upstreams = git(
        runner,
        folder,
        &["merge-base", "--is-ancestor", "HEAD", "@{u}"],
    )
    .succeeded();
    let is_the_first = || {
        !git(
            runner,
            folder,
            &["rev-parse", "--verify", "--quiet", "HEAD^"],
        )
        .succeeded()
    };
    let is_a_release = || {
        git_text(runner, folder, &["tag", "--points-at", "HEAD"]).is_some_and(|tags| {
            tags.lines()
                .any(|tag| parse_version(tag).is_some_and(|version| version.to_string() == tag))
        })
    };
    !(is_upstreams || is_the_first() || is_a_release())
}

/// The remote and the branch of it that the one checked out follows.
fn upstream_of(runner: &dyn Runner, folder: &Path) -> Result<(String, String), Finished> {
    let followed = git(
        runner,
        folder,
        &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
    );
    match followed.stdout.trim().split_once('/') {
        Some((remote, branch)) if followed.succeeded() => {
            Ok((remote.to_string(), branch.to_string()))
        }
        _ => Err(followed),
    }
}

/// Brings what the branch that is checked out follows. Whether the checkout
/// moves there by a reset, being a clone without its history in which no
/// commit was made; or what git answered when it could not.
pub(crate) fn fetch_upstream(runner: &dyn Runner, folder: &Path) -> Result<bool, Finished> {
    let (fetched, by_reset) = if is_shallow_clone(runner, folder) {
        // Asked before the fetch: there is no history to tell it by afterwards.
        let by_reset = !has_own_commits(runner, folder);
        let (remote, branch) = upstream_of(runner, folder)?;
        let tip = format!("+refs/heads/{branch}:refs/remotes/{remote}/{branch}");
        (
            git(runner, folder, &["fetch", "--depth=1", &remote, &tip]),
            by_reset,
        )
    } else {
        (git(runner, folder, &["fetch", "--tags", "--prune"]), false)
    };
    if fetched.succeeded() {
        Ok(by_reset)
    } else {
        Err(fetched)
    }
}

fn has_tag(runner: &dyn Runner, folder: &Path, tag: &str) -> bool {
    let commit = format!("refs/tags/{tag}^{{commit}}");
    git(
        runner,
        folder,
        &["rev-parse", "--verify", "--quiet", &commit],
    )
    .succeeded()
}

/// Brings the release that has one of `tags` into a clone without its history:
/// git's last command, and what came of it. A release that the remote does not
/// have is no failure.
fn fetch_tag(
    runner: &dyn Runner,
    folder: &Path,
    remote: &str,
    tags: &[String],
) -> (&'static str, Finished) {
    let wanted: Vec<String> = tags.iter().map(|tag| format!("refs/tags/{tag}")).collect();
    let mut list = vec!["ls-remote", "--refs", remote];
    list.extend(wanted.iter().map(String::as_str));
    let listed = git(runner, folder, &list);
    // A line of it: the commit, and the tag's whole name.
    let found = listed
        .stdout
        .lines()
        .find_map(|line| line.split_whitespace().nth(1))
        .map(|name| format!("+{name}:{name}"));
    match found {
        Some(tag) if listed.succeeded() => (
            "git fetch",
            git(
                runner,
                folder,
                &["fetch", "--depth=1", "--no-tags", remote, &tag],
            ),
        ),
        _ => ("git ls-remote", listed),
    }
}

/// The number of the release `version` names, as `v18.9.0` and an edition's tag do.
pub(crate) fn number_of(version: &str) -> &str {
    version
        .trim_start_matches(ENTERPRISE_TAG_PREFIX)
        .trim_start_matches(['v', 'V'])
}

/// The tag of the release `version`, looked for before anything changes, once
/// git has fetched it. `None`, once it has said so, when there is none.
pub(crate) fn release_tag_of(
    runner: &dyn Runner,
    folder: &Path,
    version: &str,
    console: &mut Console<'_>,
) -> Option<String> {
    let bare = number_of(version);
    let tags = [bare.to_string(), format!("v{bare}")];
    let tag_here = || {
        tags.iter()
            .find(|tag| has_tag(runner, folder, tag))
            .cloned()
    };
    let mut none = format!("This checkout has no release {bare} (git tag --list");
    let (command, fetched) = if is_shallow_clone(runner, folder) {
        if let Some(tag) = tag_here() {
            return Some(tag);
        }
        let remote =
            upstream_of(runner, folder).map_or_else(|_| "origin".to_string(), |(remote, _)| remote);
        let (command, fetched) = fetch_tag(runner, folder, &remote, &tags);
        if fetched.succeeded() {
            // It has only the tags it has taken: the list is the remote's.
            none = format!("OneUptime has no release {bare} (git ls-remote --tags {remote}");
        }
        (command, fetched)
    } else {
        (
            "git fetch --tags",
            git(runner, folder, &["fetch", "--tags"]),
        )
    };
    if !fetched.succeeded() {
        console.say(&format!("  {WARN} {command} failed, so only the releases this checkout already has can be picked."));
    }
    let tag = tag_here();
    if tag.is_none() {
        console.say(&format!(
            "  {STOP} {none} lists the ones it has), so nothing was changed."
        ));
    }
    tag
}
