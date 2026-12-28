//! The certificate files, written as the Node.js sidecar wrote them
//! (`CertificateFetch.js`'s `writeAtomically` and `writeFileIfChanged`,
//! Common's `LocalFile.writeAtomically` and `ensurePermissions`): whole or
//! not at all, a temporary file beside the file renamed over it, a
//! certificate `0644` and a private key exactly `0600` whatever the umask,
//! and the key given to the user nginx's workers run as when this runs as
//! root.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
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

/// Returns whether `pem_text` already satisfies strict OpenSSL/nginx PEM layout:
/// every `-----BEGIN ...-----` and `-----END ...-----` stands at column 0 on its own line,
/// body lines are non-empty base64-only lines at most 76 characters wide, and no extra text
/// sits around markers.
fn is_strict_openssl_pem(pem_text: &str) -> bool {
    let mut in_block: Option<&str> = None;
    let mut blocks = 0usize;
    let mut body_lines = 0usize;

    for raw_line in pem_text.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if let Some(expected_label) = in_block {
            if let Some(rest) = line.strip_prefix("-----END ") {
                if let Some(label) = rest.strip_suffix("-----") {
                    if label == expected_label && body_lines > 0 {
                        in_block = None;
                        blocks += 1;
                        body_lines = 0;
                        continue;
                    }
                }
            }
            if line.is_empty()
                || line.len() > 76
                || !line
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
            {
                return false;
            }
            body_lines += 1;
        } else if line.is_empty() {
            continue;
        } else if let Some(rest) = line.strip_prefix("-----BEGIN ") {
            let Some(label) = rest.strip_suffix("-----") else {
                return false;
            };
            if label.is_empty() || label != label.trim() {
                return false;
            }
            in_block = Some(label);
            body_lines = 0;
        } else {
            return false;
        }
    }

    in_block.is_none() && blocks > 0
}

/// Re-encodes malformed PEM text (indented lines, single-line spaces, tabs, or blank lines inside
/// PEM blocks) into canonical 64-character-per-line RFC 7468 PEM so OpenSSL/nginx can load
/// certificates and keys that were stored before save-time canonicalization (#21737).
///
/// Already-canonical PEMs and non-base64 inputs are returned borrowed unchanged.
pub fn canonicalize_pem_for_nginx(pem_text: &str) -> Cow<'_, str> {
    if is_strict_openssl_pem(pem_text)
        || pem_text.contains("Proc-Type:")
        || pem_text.contains("DEK-Info:")
    {
        return Cow::Borrowed(pem_text);
    }

    let mut canonical = String::new();
    let mut rest = pem_text;
    let mut blocks = 0usize;

    while let Some(begin_pos) = rest.find("-----BEGIN ") {
        let after_begin = &rest[begin_pos + 11..];
        let Some(label_end) = after_begin.find("-----") else {
            return Cow::Borrowed(pem_text);
        };
        let label = after_begin[..label_end].trim();
        if label.is_empty() {
            return Cow::Borrowed(pem_text);
        }
        let body_start = &after_begin[label_end + 5..];
        let end_marker = format!("-----END {label}-----");
        let Some(end_pos) = body_start.find(&end_marker) else {
            return Cow::Borrowed(pem_text);
        };
        let body = &body_start[..end_pos];
        let b64: String = body.chars().filter(|c| !c.is_ascii_whitespace()).collect();
        let Ok(der) = BASE64_STANDARD.decode(b64.as_bytes()) else {
            return Cow::Borrowed(pem_text);
        };
        if der.is_empty() {
            return Cow::Borrowed(pem_text);
        }
        let encoded = BASE64_STANDARD.encode(&der);
        canonical.push_str("-----BEGIN ");
        canonical.push_str(label);
        canonical.push_str("-----\n");
        for chunk in encoded.as_bytes().chunks(64) {
            canonical.push_str(&String::from_utf8_lossy(chunk));
            canonical.push('\n');
        }
        canonical.push_str("-----END ");
        canonical.push_str(label);
        canonical.push_str("-----\n");
        blocks += 1;
        rest = &body_start[end_pos + end_marker.len()..];
    }

    if blocks == 0 {
        Cow::Borrowed(pem_text)
    } else {
        Cow::Owned(canonical)
    }
}

#[cfg(test)]
mod pem_tests {
    use super::*;

    #[test]
    fn canonicalize_pem_for_nginx_repairs_indented_one_line_blank_and_tabbed_pem() {
        let der = vec![0x30u8; 96];
        let b64 = BASE64_STANDARD.encode(&der);
        let mut expected = String::from("-----BEGIN CERTIFICATE-----\n");
        for chunk in b64.as_bytes().chunks(64) {
            expected.push_str(&String::from_utf8_lossy(chunk));
            expected.push('\n');
        }
        expected.push_str("-----END CERTIFICATE-----\n");

        // Already canonical returns borrowed unchanged.
        let clean = canonicalize_pem_for_nginx(&expected);
        assert!(matches!(clean, Cow::Borrowed(_)));
        assert_eq!(clean.as_ref(), expected);

        // Indented by four spaces (YAML / Helm secret).
        let indented: String = expected
            .lines()
            .map(|line| format!("    {line}\n"))
            .collect();
        assert_eq!(canonicalize_pem_for_nginx(&indented).as_ref(), expected);

        // Single line with spaces in place of newlines.
        let one_line = expected.replace('\n', " ");
        assert_eq!(canonicalize_pem_for_nginx(&one_line).as_ref(), expected);

        // Blank lines and tabs inside the body.
        let spaced = expected.replace('\n', "\n\t\n");
        assert_eq!(canonicalize_pem_for_nginx(&spaced).as_ref(), expected);

        // Non-base64 synthetic stub stays untouched.
        let stub = "-----BEGIN CERTIFICATE-----\nexample.com 1\n-----END CERTIFICATE-----\n";
        assert!(matches!(canonicalize_pem_for_nginx(stub), Cow::Borrowed(_)));
    }
}
