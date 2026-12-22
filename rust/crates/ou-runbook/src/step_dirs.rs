//! Where a Runner step's secrets are written (a cluster's kubeconfig, an
//! SSH key, a password), as Node's KubectlExecutor keeps a kubeconfig
//! (`createKubeconfigDir`): in a directory of the step's own, made fresh
//! under a parent only the Runner's user may enter, in the Runner's
//! temporary directory, and removed with everything in it when the step is
//! done. A Runner killed mid-step never removes its step's directory: what
//! is left there goes when the Runner next starts, and all there is when it
//! stops (Node's `KubectlExecutor.initialize` and `removeAllKubeconfigs`).

use ou_config::EnvSource;
use std::io::Write as _;
use std::os::unix::fs::{
    DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _,
};
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// How a step's directory is named (Node's `KUBECONFIG_DIR_PREFIX`).
const STEP_DIR_PREFIX: &str = "job-";

/// One kind of step directory: the parent each is made under, and how the
/// Runner's messages name the secret in it.
#[derive(Debug)]
pub(crate) struct StepDirs {
    /// The parent's name in the temporary directory.
    parent: &'static str,
    /// The secret, as the refusal to write one names it.
    secret: &'static str,
    /// The secret, as the sweep's log lines name it.
    kind: &'static str,
}

/// A kubectl command's or a kubectl script's kubeconfig (Node's
/// `KUBECONFIG_PARENT_DIR_NAME`).
pub(crate) const KUBECONFIG_DIRS: StepDirs = StepDirs {
    parent: "oneuptime-kubectl",
    secret: "a cluster credential",
    kind: "kubectl",
};

/// An SSH step's key, password and known hosts. Node's Runner signs in
/// in-process and writes none; the OpenSSH client the Rust Runner runs reads
/// them from files.
pub(crate) const SSH_DIRS: StepDirs = StepDirs {
    parent: "oneuptime-ssh",
    secret: "an SSH credential",
    kind: "SSH",
};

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

/// Removes everything in `kind`'s parent in `temp_dir`, where nothing but
/// the Runner's step directories belongs (Node's `sweepOrphanedKubeconfigs`),
/// and returns how many it removed; one it cannot remove is logged and left.
/// A parent that is not a real directory of the Runner's own user is not
/// entered: the Runner writes under no other, and a link in its place could
/// lead anywhere (Node's sweep follows one, and empties the directory it
/// names).
fn sweep(temp_dir: &Path, kind: &StepDirs, own_uid: Option<u32>) -> usize {
    let parent = node_path_join(temp_dir, kind.parent);
    let runners_own = std::fs::symlink_metadata(&parent)
        .is_ok_and(|stat| stat.is_dir() && own_uid.is_none_or(|uid| uid == stat.uid()));
    if !runners_own {
        return 0;
    }
    let mut removed = 0;
    for entry in std::fs::read_dir(&parent).into_iter().flatten().flatten() {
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
                    "Could not remove abandoned {} credential directory {}: {err}",
                    kind.kind,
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
        let count = sweep(temp_dir, kind, own_uid());
        if count > 0 {
            let plural = if count == 1 { "y" } else { "ies" };
            let note = format!(
                "Reclaimed {count} abandoned {} credential director{plural} from a previous run.",
                kind.kind
            );
            tracing::info!("{note}");
        }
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
