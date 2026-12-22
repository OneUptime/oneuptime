//! The certificate files, written as the Node.js sidecar wrote them
//! (`CertificateFetch.js`'s `writeAtomically` and `writeFileIfChanged`,
//! Common's `LocalFile.writeAtomically` and `ensurePermissions`): whole or
//! not at all, a temporary file beside the file renamed over it, a
//! certificate `0644` and a private key exactly `0600` whatever the umask,
//! and the key given to the user nginx's workers run as when this runs as
//! root.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use parking_lot::Mutex;
use rustix::io::Errno;

/// A certificate's file mode.
pub const CERTIFICATE_FILE_MODE: u32 = 0o644;
/// A private key's file mode.
pub const PRIVATE_KEY_FILE_MODE: u32 = 0o600;
/// The user nginx's workers run as, who reads the private keys.
pub const NGINX_WORKER_USER: &str = "nginx";

/// Who a private key is given to.
pub trait KeyOwner: Send + Sync + std::fmt::Debug {
    /// Gives the file at `path` to the key's owner. Best effort: a file
    /// that cannot be given keeps the owner it has.
    fn give(&self, path: &Path);
}

/// Keys keep the owner they are written with (`HostCertificate.js`).
#[derive(Debug, Clone, Copy, Default)]
pub struct NoOwner;

impl KeyOwner for NoOwner {
    fn give(&self, _path: &Path) {}
}

/// Keys go to nginx's workers when this runs as root, as their user and
/// group in `/etc/passwd` say (`giveToNginx`, `applyOwnerIfRoot`).
#[derive(Debug)]
pub struct NginxOwner {
    passwd: PathBuf,
    is_root: bool,
    ids: Mutex<HashMap<String, Option<(u32, u32)>>>,
}

impl NginxOwner {
    /// nginx's workers, as the password file `passwd` names them, given the
    /// keys when this process runs as root (`is_root`).
    pub fn new(passwd: PathBuf, is_root: bool) -> Self {
        Self {
            passwd,
            is_root,
            ids: Mutex::new(HashMap::new()),
        }
    }

    /// The user and group ids of `user`, from the password file, or `None`.
    fn ids_of(&self, user: &str) -> Option<(u32, u32)> {
        if let Some(ids) = self.ids.lock().get(user) {
            return *ids;
        }
        let ids = fs::read(&self.passwd).ok().and_then(|bytes| {
            String::from_utf8_lossy(&bytes)
                .split('\n')
                .find_map(|line| {
                    let line = line.trim();
                    let parts: Vec<&str> = line.split(':').collect();
                    if line.starts_with('#') || parts.first() != Some(&user) || parts.len() < 4 {
                        return None;
                    }
                    Some((parts[2].parse().ok()?, parts[3].parse().ok()?))
                })
        });
        self.ids.lock().insert(user.to_string(), ids);
        ids
    }
}

impl KeyOwner for NginxOwner {
    fn give(&self, path: &Path) {
        if !self.is_root {
            return;
        }
        if let Some((uid, gid)) = self.ids_of(NGINX_WORKER_USER) {
            // A container that may not chown keeps the file as it is.
            let _ = std::os::unix::fs::chown(path, Some(uid), Some(gid));
        }
    }
}

/// The code Node gives an error of the file system, as `error.code` says
/// it ("ENOENT", "EACCES", ...), or what the error says when it has none.
pub fn error_code(error: &io::Error) -> String {
    let Some(errno) = Errno::from_io_error(error) else {
        return error.to_string();
    };
    let named = [
        (Errno::NOENT, "ENOENT"),
        (Errno::NOTDIR, "ENOTDIR"),
        (Errno::ACCESS, "EACCES"),
        (Errno::PERM, "EPERM"),
        (Errno::ISDIR, "EISDIR"),
        (Errno::LOOP, "ELOOP"),
        (Errno::NAMETOOLONG, "ENAMETOOLONG"),
        (Errno::IO, "EIO"),
        (Errno::MFILE, "EMFILE"),
        (Errno::NFILE, "ENFILE"),
        (Errno::NOMEM, "ENOMEM"),
        (Errno::BUSY, "EBUSY"),
        (Errno::INVAL, "EINVAL"),
        (Errno::NXIO, "ENXIO"),
        (Errno::ROFS, "EROFS"),
        (Errno::EXIST, "EEXIST"),
        (Errno::NOSPC, "ENOSPC"),
        (Errno::AGAIN, "EAGAIN"),
        (Errno::XDEV, "EXDEV"),
        (Errno::NOTEMPTY, "ENOTEMPTY"),
        (Errno::DQUOT, "EDQUOT"),
        (Errno::FBIG, "EFBIG"),
        (Errno::BADF, "EBADF"),
        (Errno::TXTBSY, "ETXTBSY"),
    ];
    named.iter().find(|(known, _)| *known == errno).map_or_else(
        || format!("E{}", errno.raw_os_error()),
        |(_, name)| (*name).to_string(),
    )
}

/// What libuv says of an error, as Node's messages say it.
fn what_node_says(error: &io::Error) -> String {
    let said = Errno::from_io_error(error).and_then(|errno| {
        [
            (Errno::NOENT, "no such file or directory"),
            (Errno::NOTDIR, "not a directory"),
            (Errno::ACCESS, "permission denied"),
            (Errno::PERM, "operation not permitted"),
            (Errno::ISDIR, "illegal operation on a directory"),
            (Errno::EXIST, "file already exists"),
            (Errno::NOSPC, "no space left on device"),
            (Errno::ROFS, "read-only file system"),
        ]
        .iter()
        .find(|(known, _)| *known == errno)
        .map(|(_, said)| (*said).to_string())
    });
    said.unwrap_or_else(|| {
        let said = error.to_string();
        let said = said.split(" (os error").next().unwrap_or(&said).to_string();
        let mut chars = said.chars();
        chars
            .next()
            .map(|first| first.to_lowercase().chain(chars).collect())
            .unwrap_or_default()
    })
}

/// An error of the file system, as Node says it:
/// `CODE: what libuv says, syscall 'path'`.
pub fn node_error(error: &io::Error, syscall: &str, path: &Path) -> String {
    format!(
        "{}: {}, {syscall} '{}'",
        error_code(error),
        what_node_says(error),
        path.display()
    )
}

/// An error of `syscall` on `path`, said as Node says it.
fn as_node_says<'a>(syscall: &'a str, path: &'a Path) -> impl Fn(io::Error) -> io::Error + 'a {
    move |error| io::Error::new(error.kind(), node_error(&error, syscall, path))
}

/// The file beside `path` a write goes to before it is renamed over it:
/// `.<name>.<pid>.<12 hex digits>.tmp`.
fn temporary_beside(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let random = uuid::Uuid::new_v4().simple().to_string();
    path.with_file_name(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        &random[..12]
    ))
}

/// Writes `content` to `path` whole or not at all: a temporary file beside
/// it, renamed over it.
pub fn write_atomically(
    path: &Path,
    content: &str,
    is_private_key: bool,
    owner: &dyn KeyOwner,
) -> io::Result<()> {
    let mode = if is_private_key {
        PRIVATE_KEY_FILE_MODE
    } else {
        CERTIFICATE_FILE_MODE
    };
    let temporary = temporary_beside(path);
    let written = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(mode)
            .open(&temporary)
            .map_err(as_node_says("open", &temporary))?;
        file.write_all(content.as_bytes())
            .map_err(as_node_says("write", &temporary))?;
        drop(file);
        // Whatever the umask: a private key is exactly 0600.
        fs::set_permissions(&temporary, fs::Permissions::from_mode(mode))
            .map_err(as_node_says("chmod", &temporary))?;
        if is_private_key {
            owner.give(&temporary);
        }
        fs::rename(&temporary, path).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!(
                    "{}: {}, rename '{}' -> '{}'",
                    error_code(&error),
                    what_node_says(&error),
                    temporary.display(),
                    path.display()
                ),
            )
        })
    })();
    if written.is_err() {
        // Never written, or written and not renamed.
        let _ = fs::remove_file(&temporary);
    }
    written
}

/// Writes `content` to `path` when its bytes changed: whether it did. A
/// private key whose bytes did not change is made `0600` and given to its
/// owner again, when it is not.
pub fn write_if_changed(
    path: &Path,
    content: &str,
    is_private_key: bool,
    owner: &dyn KeyOwner,
) -> io::Result<bool> {
    let existing = fs::read(path)
        .ok()
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
    if existing.as_deref() == Some(content) {
        if is_private_key {
            ensure_private(path, owner);
        }
        return Ok(false);
    }
    write_atomically(path, content, is_private_key, owner)?;
    Ok(true)
}

/// A private key that is `0600` and its owner's (`ensurePermissions`).
/// Best effort: a file that cannot be changed is kept as it is.
pub fn ensure_private(path: &Path, owner: &dyn KeyOwner) {
    let Ok(stats) = fs::metadata(path) else {
        return;
    };
    if stats.permissions().mode() & 0o777 != PRIVATE_KEY_FILE_MODE
        && fs::set_permissions(path, fs::Permissions::from_mode(PRIVATE_KEY_FILE_MODE)).is_err()
    {
        return;
    }
    owner.give(path);
}
