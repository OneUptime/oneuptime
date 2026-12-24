//! Where a Runner step's secrets are written (a cluster's kubeconfig, an
//! SSH key, a password), as Node's KubectlExecutor keeps a kubeconfig
//! (`createKubeconfigDir`): in a directory of the step's own, made fresh
//! under a parent only the Runner's user may enter, in the Runner's
//! temporary directory, and removed with everything in it when the step is
//! done. A Runner killed mid-step never removes its step's directory: what
//! is left there goes when the Runner next starts, and all there is when it
//! stops (Node's `KubectlExecutor.initialize` and `removeAllKubeconfigs`).
//!
//! The workspace of a code fix, where its repositories are cloned, is made
//! and removed the same way (Node's `WorkspaceManager`). What a killed Runner
//! left goes after a day, for another Runner of this user can be at work in a
//! younger one.

use chrono::{DateTime, TimeDelta, Utc};
use ou_config::EnvSource;
use std::io::Write as _;
use std::os::unix::fs::{
    DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _,
};
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// How a step's directory is named (Node's `KUBECONFIG_DIR_PREFIX`).
const STEP_DIR_PREFIX: &str = "job-";

/// One kind of directory: the parent each is made under, and how the
/// Runner's messages name what is in it.
#[derive(Debug)]
pub(crate) struct StepDirs {
    /// The parent's name in the temporary directory.
    parent: &'static str,
    /// What is in it, as the refusal to write one names it.
    secret: &'static str,
    /// One of them, and several, as the sweep's log lines name them.
    names: [&'static str; 2],
}

/// A kubectl command's or a kubectl script's kubeconfig (Node's
/// `KUBECONFIG_PARENT_DIR_NAME`).
pub(crate) const KUBECONFIG_DIRS: StepDirs = StepDirs {
    parent: "oneuptime-kubectl",
    secret: "a cluster credential",
    names: [
        "kubectl credential directory",
        "kubectl credential directories",
    ],
};

/// An SSH step's key, password and known hosts. Node's Runner signs in
/// in-process and writes none; the OpenSSH client the Rust Runner runs reads
/// them from files.
pub(crate) const SSH_DIRS: StepDirs = StepDirs {
    parent: "oneuptime-ssh",
    secret: "an SSH credential",
    names: ["SSH credential directory", "SSH credential directories"],
};

/// The workspace of a code fix: the clones of its repositories, and what the
/// Runner's git needs beside them (Node's `WorkspaceManager`).
const WORKSPACES: StepDirs = StepDirs {
    parent: "oneuptime-ai-agent",
    secret: "a repository",
    names: ["code-fix workspace", "code-fix workspaces"],
};

/// How a workspace's name begins. The time it was made follows, in
/// milliseconds (Node's `WORKSPACE_NAME_PREFIX`).
const WORKSPACE_PREFIX: &str = "task-";

/// How old a workspace is when no code fix can be at work in it any more
/// (Node's `WORKSPACE_MAX_AGE_HOURS`).
const WORKSPACE_MAX_AGE: TimeDelta = TimeDelta::hours(24);

/// The Runner's temporary directory, as Node's `os.tmpdir()` reads it:
/// `TMPDIR`, else `TMP`, else `TEMP` (the first that is set and not empty),
/// else /tmp. The trailing "/" Node drops makes no difference once a name is
/// joined to it.
pub(crate) fn node_temp_dir(env: &EnvSource) -> PathBuf {
    ["TMPDIR", "TMP", "TEMP"]
        .into_iter()
        .find_map(|name| env.get(name).filter(|value| !value.is_empty()))
        .map_or_else(default_temp_dir, PathBuf::from)
}

/// /tmp: the temporary directory where no setting names another.
pub(crate) fn default_temp_dir() -> PathBuf {
    PathBuf::from("/tmp")
}

/// `path.join(base, name)` as Node joins and normalizes it: no empty or "."
/// segment, and each ".." taking away the segment before it (above the
/// root, nothing).
fn node_path_join(base: &Path, name: &str) -> PathBuf {
    let joined = format!("{}/{name}", base.to_string_lossy());
    let absolute = joined.starts_with('/');
    let mut segments: Vec<&str> = Vec::new();
    for segment in joined.split('/') {
        match segment {
            "" | "." => {}
            ".." if segments.last().is_some_and(|last| *last != "..") => {
                segments.pop();
            }
            ".." if absolute => {}
            segment => segments.push(segment),
        }
    }
    let body = segments.join("/");
    PathBuf::from(if absolute { format!("/{body}") } else { body })
}

/// The Runner's own user (Node's `process.getuid()`): the owner of its
/// /proc/self. None where there is no /proc to ask; no owner is then
/// checked.
fn own_uid() -> Option<u32> {
    std::fs::metadata("/proc/self").ok().map(|stat| stat.uid())
}

/// `kind`'s parent in `temp_dir`, ready for a step's directory as Node's
/// `createKubeconfigDir` makes it: made when missing (and any directory
/// above it), for the Runner's user alone; refused when something else is
/// in its place, or another user owns it (on a shared /tmp, that user could
/// rename or replace what is in it); made private again when a permissive
/// umask left it open. Checked on every use, never trusted once.
fn ready_parent(
    temp_dir: &Path,
    kind: &StepDirs,
    own_uid: Option<u32>,
) -> std::io::Result<PathBuf> {
    let parent = node_path_join(temp_dir, kind.parent);
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&parent)?;
    let stat = std::fs::symlink_metadata(&parent)?;
    if !stat.is_dir() {
        return Err(std::io::Error::other(format!(
            "{} exists but is not a directory (a symlink or file is in its place).",
            parent.display()
        )));
    }
    if own_uid.is_some_and(|uid| uid != stat.uid()) {
        return Err(std::io::Error::other(format!(
            "{} is owned by another user (uid {}); refusing to write {} under it.",
            parent.display(),
            stat.uid(),
            kind.secret
        )));
    }
    // mkdir's mode is subject to the umask; make the directory private regardless.
    if stat.mode() & 0o077 != 0 {
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(parent)
}

/// A new directory for one step's secrets, under `kind`'s parent in
/// `temp_dir` (Node's `createKubeconfigDir`).
pub(crate) fn step_dir(temp_dir: &Path, kind: &StepDirs) -> std::io::Result<PrivateDir> {
    PrivateDir::create_in(&ready_parent(temp_dir, kind, own_uid())?, STEP_DIR_PREFIX)
}

/// A new workspace for a code fix, under its parent in `temp_dir` (Node's
/// `createWorkspace`).
pub(crate) fn workspace(temp_dir: &Path) -> std::io::Result<PrivateDir> {
    let parent = ready_parent(temp_dir, &WORKSPACES, own_uid())?;
    let made = Utc::now().timestamp_millis();
    PrivateDir::create_in(&parent, &format!("{WORKSPACE_PREFIX}{made}-"))
}

/// Whether the workspace `name` is over [`WORKSPACE_MAX_AGE`] old. What has
/// another name is no workspace (Node's `timestampFromWorkspaceName`).
fn is_left_behind(name: &str, now: DateTime<Utc>) -> bool {
    name.strip_prefix(WORKSPACE_PREFIX)
        .and_then(|name| name.split_once('-'))
        .and_then(|(made, _)| made.parse().ok())
        .and_then(DateTime::from_timestamp_millis)
        .is_some_and(|made| now - made > WORKSPACE_MAX_AGE)
}

/// Removes everything in `kind`'s parent in `temp_dir`, where nothing but
/// the Runner's step directories belongs (Node's `sweepOrphanedKubeconfigs`).
fn sweep(temp_dir: &Path, kind: &StepDirs, own_uid: Option<u32>) -> usize {
    sweep_named(temp_dir, kind, own_uid, |_| true)
}

/// Removes what is in `kind`'s parent in `temp_dir` with a name that
/// `is_to_go`, and returns how many it removed; one it cannot remove is
/// logged and left.
/// A parent that is not a real directory of the Runner's own user is not
/// entered: the Runner writes under no other, and a link in its place could
/// lead anywhere (Node's sweep follows one, and empties the directory it
/// names).
fn sweep_named(
    temp_dir: &Path,
    kind: &StepDirs,
    own_uid: Option<u32>,
    is_to_go: impl Fn(&str) -> bool,
) -> usize {
    let parent = node_path_join(temp_dir, kind.parent);
    let runners_own = std::fs::symlink_metadata(&parent)
        .is_ok_and(|stat| stat.is_dir() && own_uid.is_none_or(|uid| uid == stat.uid()));
    if !runners_own {
        return 0;
    }
    let mut removed = 0;
    for entry in std::fs::read_dir(&parent).into_iter().flatten().flatten() {
        if !is_to_go(&entry.file_name().to_string_lossy()) {
            continue;
        }
        let path = entry.path();
        let gone = if entry.file_type().is_ok_and(|entry| entry.is_dir()) {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
        match gone {
            Ok(()) => removed += 1,
            Err(err) => {
                let warning = format!(
                    "Could not remove abandoned {} {}: {err}",
                    kind.names[0],
                    path.display()
                );
                tracing::warn!("{warning}");
            }
        }
    }
    removed
}

/// When the Runner starts, in every mode, before it runs anything (Node's
/// `KubectlExecutor.initialize`, Runner/Index.ts): removes what an earlier
/// life of it left in its step directories, and says how many it took back.
pub(crate) fn reclaim_step_dirs(temp_dir: &Path) {
    for kind in [&KUBECONFIG_DIRS, &SSH_DIRS] {
        note_reclaimed(kind, sweep(temp_dir, kind, own_uid()));
    }
}

/// Says that `count` directories of `kind` were taken back, if any were.
fn note_reclaimed(kind: &StepDirs, count: usize) {
    if count > 0 {
        let name = kind.names[usize::from(count > 1)];
        tracing::info!("Reclaimed {count} abandoned {name} from a previous run.");
    }
}

/// Removes the workspaces that a Runner left behind which was killed in the
/// middle of a code fix, and says how many (Node's `cleanupOldWorkspaces`).
pub(crate) async fn reclaim_workspaces(temp_dir: PathBuf) {
    let now = Utc::now();
    let sweep = move || {
        sweep_named(&temp_dir, &WORKSPACES, own_uid(), |name| {
            is_left_behind(name, now)
        })
    };
    // The clone of a repository can have very many files.
    match tokio::task::spawn_blocking(sweep).await {
        Ok(count) => note_reclaimed(&WORKSPACES, count),
        Err(error) => tracing::error!(%error, "Could not look for abandoned code-fix workspaces"),
    }
}

/// When the Runner stops (Node's `removeAllKubeconfigs`, on SIGTERM and
/// SIGINT): removes everything in its step directories, a running step's
/// too. kubectl reads its kubeconfig as it starts, ssh its key and password
/// as it signs in, and the alternative, a SIGKILL after the grace period,
/// would leave them on disk.
pub(crate) fn remove_step_dirs(temp_dir: &Path) {
    for kind in [&KUBECONFIG_DIRS, &SSH_DIRS] {
        sweep(temp_dir, kind, own_uid());
    }
}

/// A directory only the Runner's own user may enter, made fresh for one
/// step and removed with everything in it when the step is done with it
/// (Node's `fs.mkdtemp` and `chmod 0700`, then `fs.rm` in a `finally`).
#[derive(Debug)]
pub(crate) struct PrivateDir(PathBuf);

impl PrivateDir {
    /// A new directory in `parent`, named `prefix` and a random id; never
    /// one that was there before.
    fn create_in(parent: &Path, prefix: &str) -> std::io::Result<Self> {
        let path = parent.join(format!("{prefix}{}", Uuid::new_v4().simple()));
        std::fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }

    /// Where it is.
    pub(crate) fn path(&self) -> &Path {
        &self.0
    }

    /// Writes `text` to a new file `name` in it, with `mode` (only its
    /// owner's, for a secret).
    pub(crate) fn write_file(&self, name: &str, text: &str, mode: u32) -> std::io::Result<PathBuf> {
        let path = self.0.join(name);
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&path)?
            .write_all(text.as_bytes())?;
        Ok(path)
    }
}

impl Drop for PrivateDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_parent_is_where_nodes_path_join_puts_it() {
        // Node's path.join(base, "oneuptime-kubectl") for each base.
        for (base, joined) in [
            ("/tmp/x/./y/../", "/tmp/x/oneuptime-kubectl"),
            ("rel/../..", "../oneuptime-kubectl"),
            ("/..", "/oneuptime-kubectl"),
            ("a//b", "a/b/oneuptime-kubectl"),
            ("./a", "a/oneuptime-kubectl"),
            ("/", "/oneuptime-kubectl"),
            ("//", "/oneuptime-kubectl"),
            ("/a/b/../../..", "/oneuptime-kubectl"),
            ("../a/./../..", "../../oneuptime-kubectl"),
            ("x/..", "oneuptime-kubectl"),
        ] {
            assert_eq!(
                node_path_join(Path::new(base), "oneuptime-kubectl"),
                PathBuf::from(joined),
                "{base}"
            );
        }
    }

    /// Every way a parent is made ready, in one build: what Node's
    /// `createKubeconfigDir` refuses and what it makes private again.
    #[test]
    fn a_parent_is_made_private_and_refused_where_node_refuses_it() -> TestResult {
        let temp = tempfile::TempDir::new()?;
        let parent = temp.path().join("oneuptime-ssh");
        // Made when missing, the Runner's alone.
        assert_eq!(ready_parent(temp.path(), &SSH_DIRS, own_uid())?, parent);
        assert_eq!(std::fs::metadata(&parent)?.mode() & 0o777, 0o700);
        // Left open by a permissive umask: made private again.
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o755))?;
        assert_eq!(ready_parent(temp.path(), &SSH_DIRS, own_uid())?, parent);
        assert_eq!(std::fs::metadata(&parent)?.mode() & 0o777, 0o700);
        // A link in its place.
        let linked = temp.path().join("linked");
        std::fs::create_dir(&linked)?;
        std::os::unix::fs::symlink(&parent, linked.join("oneuptime-ssh"))?;
        assert_eq!(
            ready_parent(&linked, &SSH_DIRS, own_uid()).map_err(|err| err.to_string()),
            Err(format!(
                "{}/oneuptime-ssh exists but is not a directory (a symlink or file is in its place).",
                linked.display()
            ))
        );
        Ok(())
    }

    /// A workspace is the Runner's alone, and made under no folder but the Runner's own.
    #[test]
    fn a_workspace_is_private_under_a_parent_that_is_checked_each_time() -> TestResult {
        let temp = tempfile::TempDir::new()?;
        let parent = temp.path().join("oneuptime-ai-agent");
        // As an older Runner left it.
        std::fs::create_dir(&parent)?;
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o755))?;
        let made = workspace(temp.path())?;
        let path = made.path().to_path_buf();
        assert_eq!(path.parent(), Some(parent.as_path()));
        for folder in [&parent, &path] {
            assert_eq!(std::fs::metadata(folder)?.mode() & 0o777, 0o700);
        }
        drop(made);
        assert!(!path.exists());

        // A link in the parent's place, and another user's folder.
        let linked = temp.path().join("linked");
        std::fs::create_dir(&linked)?;
        std::os::unix::fs::symlink(&parent, linked.join("oneuptime-ai-agent"))?;
        assert!(workspace(&linked).is_err());
        assert_eq!(std::fs::read_dir(&parent)?.count(), 0);
        let owner = std::fs::metadata(&parent)?.uid();
        let someone_else = Some(owner.wrapping_add(1));
        assert_eq!(
            ready_parent(temp.path(), &WORKSPACES, someone_else).map_err(|err| err.to_string()),
            Err(format!(
                "{} is owned by another user (uid {owner}); refusing to write a repository under it.",
                parent.display()
            ))
        );
        Ok(())
    }

    #[test]
    fn a_workspace_is_left_behind_after_a_day() {
        let now = DateTime::UNIX_EPOCH + TimeDelta::days(20_000);
        let a_day_ago = (now - TimeDelta::hours(24)).timestamp_millis();
        let before = a_day_ago - 1;
        for (name, is_left) in [
            (format!("task-{before}-1a2b3c4d"), true),
            // As 18.7.6 named them, with the task's id.
            (
                format!("task-{before}-0f8fad5b-d9cb-469f-a165-70867728950e-1a2b3c4d"),
                true,
            ),
            (format!("task-{a_day_ago}-1a2b3c4d"), false),
            (format!("task-{}-1a2b3c4d", now.timestamp_millis()), false),
            (format!("task-{before}"), false),
            (format!("job-{before}-1a2b3c4d"), false),
            ("task-some-notes".to_string(), false),
            ("notes".to_string(), false),
        ] {
            assert_eq!(is_left_behind(&name, now), is_left, "{name}");
        }
    }

    /// Another user's parent: no test can make one without being root, so
    /// the Runner is told it is someone else.
    #[test]
    fn a_parent_another_user_owns_is_neither_written_under_nor_swept() -> TestResult {
        let temp = tempfile::TempDir::new()?;
        let parent = temp.path().join("oneuptime-kubectl");
        std::fs::create_dir(&parent)?;
        std::fs::write(parent.join("theirs"), "x")?;
        let owner = std::fs::metadata(&parent)?.uid();
        let someone_else = Some(owner.wrapping_add(1));

        let refused = ready_parent(temp.path(), &KUBECONFIG_DIRS, someone_else)
            .map_err(|err| err.to_string());
        assert_eq!(
            refused,
            Err(format!(
                "{} is owned by another user (uid {owner}); refusing to write a cluster credential under it.",
                parent.display()
            ))
        );
        assert_eq!(sweep(temp.path(), &KUBECONFIG_DIRS, someone_else), 0);
        assert!(parent.join("theirs").exists());

        // The Runner's own parent is swept.
        assert_eq!(sweep(temp.path(), &KUBECONFIG_DIRS, Some(owner)), 1);
        assert!(!parent.join("theirs").exists());
        Ok(())
    }
}
