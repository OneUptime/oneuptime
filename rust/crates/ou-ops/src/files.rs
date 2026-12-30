//! config.env on disk: written whole or not at all, a copy kept before a
//! change, and kept its owner's alone (WriteConfig.js, ConfigFileAccess.js).

use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use rand::RngCore;

use crate::CONFIG_FILE;

/// Read and write for its owner, nothing for anyone else.
pub const PRIVATE_MODE: u32 = 0o600;
/// Read, write, and traverse for its owner, nothing for anyone else.
pub const PRIVATE_DIR_MODE: u32 = 0o700;
/// Read or write for its group or everybody else.
const SHARED_BITS: u32 = 0o066;
const SHARED_READ_BITS: u32 = 0o044;
const SHARED_WRITE_BITS: u32 = 0o022;

/// The id this process runs as: the owner of `/proc/self`, as Linux makes it.
pub fn current_uid() -> Option<u32> {
    fs::metadata("/proc/self").ok().map(|meta| meta.uid())
}

/// The name of the user with id `uid`, from `passwd` (`/etc/passwd`'s lines).
pub fn user_name_in(passwd: &str, uid: u32) -> Option<String> {
    passwd.split('\n').find_map(|line| {
        let fields: Vec<&str> = line.split(':').collect();
        (fields.len() > 2 && fields[2] == uid.to_string()).then(|| fields[0].to_string())
    })
}

/// A user as a sentence names them, from `passwd`.
pub fn user_label_in(passwd: &str, uid: u32) -> String {
    user_name_in(passwd, uid).unwrap_or(format!("the user with id {uid}"))
}

/// A user as a command names them, from `passwd`: their name, or their id.
pub fn user_argument_in(passwd: &str, uid: u32) -> String {
    user_name_in(passwd, uid).unwrap_or(uid.to_string())
}

fn passwd() -> String {
    fs::read_to_string("/etc/passwd").unwrap_or_default()
}

fn user_label_of(uid: u32) -> String {
    user_label_in(&passwd(), uid)
}

fn user_argument_of(uid: u32) -> String {
    user_argument_in(&passwd(), uid)
}

/// `640` for a mode.
pub fn mode_text(mode: u32) -> String {
    format!("{:03o}", mode & 0o777)
}

/// What a finding says of config.env: its words and what to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
    /// What is wrong.
    pub message: String,
    /// What to do about it.
    pub fix: String,
}

struct Access {
    mode: u32,
    owner: u32,
    readable: bool,
}

fn access_of(path: &Path) -> Option<Access> {
    let meta = fs::metadata(path).ok().filter(|meta| meta.is_file())?;
    let readable = File::open(path).is_ok();
    Some(Access {
        mode: meta.mode() & 0o777,
        owner: meta.uid(),
        readable,
    })
}

/// ConfigFileAccess.js's `unreadableFindingOf`: config.env this user cannot
/// read, and whose it is. `command` is what to run again.
pub fn unreadable_finding_of(path: &Path, command: &str, uid: Option<u32>) -> Option<Said> {
    let access = access_of(path).filter(|access| !access.readable)?;
    if uid == Some(access.owner) {
        return Some(Said {
            message: format!(
                "{CONFIG_FILE} is here, but its mode, {}, lets nobody read it.",
                mode_text(access.mode)
            ),
            fix: format!("Run chmod 600 {CONFIG_FILE}: then only you can."),
        });
    }
    let owner = user_label_of(access.owner);
    let user = uid.map(user_argument_of);
    Some(Said {
        message: format!(
            "{CONFIG_FILE} is here, but {} cannot read it: it belongs to {owner}, with mode {}. It holds OneUptime's passwords and keys, so only its owner reads it.",
            user.as_deref().unwrap_or("you"),
            mode_text(access.mode)
        ),
        fix: format!(
            "Run {command} as {owner}, or make {CONFIG_FILE} yours: sudo chown {} {CONFIG_FILE}",
            user.as_deref().unwrap_or("$(id -un)")
        ),
    })
}

/// ConfigFileAccess.js's `sharedFindingOf`: config.env others can read or change.
pub fn shared_finding_of(path: &Path, uid: Option<u32>) -> Option<Said> {
    let access =
        access_of(path).filter(|access| access.readable && access.mode & SHARED_BITS != 0)?;
    let owner = user_label_of(access.owner);
    let can_read = access.mode & SHARED_READ_BITS != 0;
    let can_change = access.mode & SHARED_WRITE_BITS != 0;
    let can = match (can_read, can_change) {
        (true, true) => "read and change",
        (true, false) => "read",
        _ => "change",
    };
    let is_owner = uid == Some(access.owner);
    let others = if is_owner {
        "Other users of this server".to_string()
    } else {
        format!("Users of this server other than {owner}")
    };
    let fix = if is_owner {
        format!("Run chmod 600 {CONFIG_FILE}, or npm run doctor -- --fix, so only you can.")
    } else if uid == Some(0) {
        format!("Run chmod 600 {CONFIG_FILE}, or npm run doctor -- --fix, so only {owner} and root can, then run npm start as {owner} or root.")
    } else {
        format!("Only {owner} or root can change that: as {owner}, run chmod 600 {CONFIG_FILE}. Then only {owner} and root can run npm start here.")
    };
    Some(Said {
        message: format!(
            "{others} can {can} {CONFIG_FILE} (mode {}), and it holds OneUptime's passwords and keys.",
            mode_text(access.mode)
        ),
        fix,
    })
}

/// What `make_private` did: whether it changed the mode, and the line to say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MadePrivate {
    /// Whether config.env is private now.
    pub changed: bool,
    /// What to say.
    pub line: String,
}

/// ConfigFileAccess.js's `makePrivate`: config.env made its owner's alone
/// when others can read or change it and this user may change its mode.
pub fn make_private(path: &Path, uid: Option<u32>) -> Option<MadePrivate> {
    make_private_with(path, uid, &set_private_mode)
}

fn set_private_mode(path: &Path) -> std::io::Result<()> {
    fs::set_permissions(path, Permissions::from_mode(PRIVATE_MODE))
}

/// `make_private`, changing the mode with `set_mode`.
pub fn make_private_with(
    path: &Path,
    uid: Option<u32>,
    set_mode: &dyn Fn(&Path) -> std::io::Result<()>,
) -> Option<MadePrivate> {
    let access = access_of(path)?;
    if access.mode & SHARED_BITS == 0 || (uid != Some(access.owner) && uid != Some(0)) {
        return None;
    }
    let (changed, line) = match set_mode(path) {
        Err(error) => (false, format!("{CONFIG_FILE} could not be made private ({error}).")),
        Ok(()) if access_of(path).is_some_and(|after| after.mode & SHARED_BITS != 0) => (false, format!("chmod 600 {CONFIG_FILE} changed nothing: the file system it is on keeps no permissions, as a Windows drive under WSL does. Keep the oneuptime folder on a Linux file system.")),
        Ok(()) => (true, format!("Made {CONFIG_FILE} private: only {} can read and change it now (mode 600).", user_label_of(access.owner))),
    };
    Some(MadePrivate { changed, line })
}

/// WriteConfig.js's `backupPathOf`: `config.env.bak-20261212-093000`.
pub fn backup_path_of(path: &Path, now: DateTime<Utc>) -> PathBuf {
    PathBuf::from(format!(
        "{}.bak-{}",
        path.display(),
        now.format("%Y%m%d-%H%M%S")
    ))
}

/// WriteConfig.js's `backUpConfig`: a copy of `path` beside it, never over
/// another, owned as it is.
pub fn back_up_config(path: &Path, now: DateTime<Utc>) -> std::io::Result<PathBuf> {
    let base = backup_path_of(path, now);
    let original = fs::metadata(path)?;
    let contents = fs::read(path)?;
    for attempt in 1..=100 {
        let candidate = if attempt == 1 {
            base.clone()
        } else {
            PathBuf::from(format!("{}-{attempt}", base.display()))
        };
        let written = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(original.mode() & 0o7777)
            .open(&candidate)
            .and_then(|mut copy| copy.write_all(&contents));
        match written {
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => {
                let _ = fs::remove_file(&candidate);
                return Err(error);
            }
            Ok(()) => {
                // Another owner can only be kept by root; the copy is this user's otherwise.
                let _ = std::os::unix::fs::chown(
                    &candidate,
                    Some(original.uid()),
                    Some(original.gid()),
                );
                return Ok(candidate);
            }
        }
    }
    Err(std::io::Error::other(format!(
        "{} and 99 more backups of it exist already.",
        base.display()
    )))
}

/// Creates `path` (and missing parent directories) and sets `path` to owner-only mode `0o700`.
pub fn create_private_dir_all(path: &Path) -> std::io::Result<()> {
    fs::create_dir_all(path)?;
    fs::set_permissions(path, Permissions::from_mode(PRIVATE_DIR_MODE))
}

/// Sets `path` to owner-only mode `0o600`.
pub fn set_private_file_mode(path: &Path) -> std::io::Result<()> {
    fs::set_permissions(path, Permissions::from_mode(PRIVATE_MODE))
}

/// Creates or truncates `path` with owner-only mode `0o600` (enforced via `fchmod`).
pub fn create_private_file(path: &Path) -> std::io::Result<File> {
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(PRIVATE_MODE)
        .open(path)?;
    file.set_permissions(Permissions::from_mode(PRIVATE_MODE))?;
    Ok(file)
}

/// Opens `path` for appending (creating it if absent) with owner-only mode `0o600`.
pub fn open_private_append(path: &Path) -> std::io::Result<File> {
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(PRIVATE_MODE)
        .open(path)?;
    file.set_permissions(Permissions::from_mode(PRIVATE_MODE))?;
    Ok(file)
}

/// WriteConfig.js's `writeFileAtomically`: `contents` written beside the
/// file using an exclusive random temporary file (`O_CREAT | O_EXCL`), then
/// renamed over it, so a reader sees the old file or the new one whole. An
/// existing file keeps its mode and owner; a new one gets `mode` unconditionally.
pub fn write_file_atomically(path: &Path, contents: &str, mode: u32) -> std::io::Result<()> {
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let existing = fs::metadata(&target).ok();
    if existing.is_some() {
        // As accessSync(W_OK): refuse a file this user may not write.
        OpenOptions::new().append(true).open(&target)?;
    }
    let folder = target.parent().unwrap_or(Path::new(".")).to_path_buf();
    let name = target
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let pid = std::process::id();
    let final_mode = existing.as_ref().map_or(mode, |meta| meta.mode() & 0o7777);
    let mut nonce = [0u8; 6];
    for _ in 0u32..100 {
        rand::rngs::OsRng.fill_bytes(&mut nonce);
        let temporary = folder.join(format!("{name}.tmp-{pid}-{}", hex::encode(nonce)));
        let opened = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(final_mode)
            .open(&temporary);
        let mut file = match opened {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        let written = (|| -> std::io::Result<()> {
            file.set_permissions(Permissions::from_mode(final_mode))?;
            if let Some(meta) = existing.as_ref() {
                let _ = std::os::unix::fs::fchown(&file, Some(meta.uid()), Some(meta.gid()));
            }
            file.write_all(contents.as_bytes())?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temporary, &target)
        })();
        if let Err(error) = written {
            let _ = fs::remove_file(&temporary);
            return Err(error);
        }
        // A folder that cannot be synced leaves the rename to the file system.
        let _ = File::open(&folder).and_then(|folder| folder.sync_all());
        return Ok(());
    }
    Err(std::io::Error::new(
        ErrorKind::AlreadyExists,
        format!(
            "Could not create a temporary file beside {} after 100 attempts.",
            target.display()
        ),
    ))
}

/// Writes `bytes` to a fresh `0o600` sibling temporary file (refusing to follow a
/// pre-existing temp symlink via `create_new(true)`), syncs it, and atomically renames
/// it over `path` so any pre-existing `0o644` file or symlink at `path` is replaced
/// with an owner-only `0o600` regular file (`#16155`).
pub fn write_bytes_atomically_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let folder = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let pid = std::process::id();
    for attempt in 0u32..100 {
        let temporary = folder.join(format!("{name}.tmp-{pid}-{attempt}"));
        let opened = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(PRIVATE_MODE)
            .open(&temporary);
        let mut file = match opened {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        let written = file
            .set_permissions(Permissions::from_mode(PRIVATE_MODE))
            .and_then(|()| file.write_all(bytes))
            .and_then(|()| file.sync_all())
            .and_then(|()| fs::rename(&temporary, path));
        if let Err(error) = written {
            let _ = fs::remove_file(&temporary);
            return Err(error);
        }
        let _ = File::open(folder).and_then(|dir| dir.sync_all());
        return Ok(());
    }
    Err(std::io::Error::new(
        ErrorKind::AlreadyExists,
        format!(
            "Could not create a temporary file beside {} after 100 attempts.",
            path.display()
        ),
    ))
}

/// WriteConfig.js's `rewriteConfig`: a copy kept, then the file written
/// whole; the copy removed again when the write fails.
pub fn rewrite_config(path: &Path, contents: &str, now: DateTime<Utc>) -> std::io::Result<PathBuf> {
    let backup = back_up_config(path, now)?;
    if let Err(error) = write_file_atomically(path, contents, PRIVATE_MODE) {
        let _ = fs::remove_file(&backup);
        return Err(error);
    }
    Ok(backup)
}

/// An error's code as Node names it (`ENOSPC`), or "".
pub fn error_code_of(error: &std::io::Error) -> &'static str {
    match error.kind() {
        ErrorKind::StorageFull => "ENOSPC",
        ErrorKind::QuotaExceeded => "EDQUOT",
        ErrorKind::PermissionDenied => "EACCES",
        ErrorKind::ReadOnlyFilesystem => "EROFS",
        _ => "",
    }
}

/// WriteConfig.js's `notWrittenReasonOf`.
pub fn not_written_reason_of(error: &std::io::Error) -> String {
    let code = error_code_of(error);
    let why = match code {
        "ENOSPC" => "the disk it is on is full",
        "EDQUOT" => "the disk quota of this user is used up",
        "EACCES" => "this user may not write it",
        "EROFS" => "it is on a file system that is read-only",
        _ => return error.to_string(),
    };
    format!("{why} ({code})")
}

/// WriteConfig.js's `notWrittenFixOf`.
pub fn not_written_fix_of(error: &std::io::Error, command: &str) -> String {
    match error_code_of(error) {
        "ENOSPC" | "EDQUOT" => format!("Free up space on that disk, then run {command} again."),
        "EACCES" => format!("Run {command} again as the user that owns config.env and its folder."),
        _ => format!("Make config.env writable, then run {command} again."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_bytes_atomically_private_tightens_existing_0644_and_replaces_symlinks(
    ) -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let bundle = dir.path().join("oneuptime-support.tar.gz");

        // Pre-create a world-readable 0o644 file at the destination path.
        fs::write(&bundle, b"old-world-readable")?;
        fs::set_permissions(&bundle, Permissions::from_mode(0o644))?;
        assert_eq!(fs::metadata(&bundle)?.mode() & 0o777, 0o644);

        write_bytes_atomically_private(&bundle, b"new-private-bundle")?;
        assert_eq!(fs::read(&bundle)?, b"new-private-bundle");
        assert_eq!(
            fs::symlink_metadata(&bundle)?.mode() & 0o777,
            PRIVATE_MODE,
            "rewritten bundle must have mode 0o600"
        );

        // Pre-create a symlink at another path: rename must replace the symlink itself
        // without modifying its target.
        let decoy = dir.path().join("decoy.txt");
        fs::write(&decoy, b"untouched")?;
        let link = dir.path().join("bundle-link.tar.gz");
        std::os::unix::fs::symlink(&decoy, &link)?;

        write_bytes_atomically_private(&link, b"replaced-atomically")?;
        let meta = fs::symlink_metadata(&link)?;
        assert!(meta.file_type().is_file());
        assert_eq!(meta.mode() & 0o777, PRIVATE_MODE);
        assert_eq!(fs::read(&link)?, b"replaced-atomically");
        assert_eq!(fs::read(&decoy)?, b"untouched");
        Ok(())
    }
}
